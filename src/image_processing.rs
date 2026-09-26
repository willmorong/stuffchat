use crate::errors::ApiError;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader};
use serde::Deserialize;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const MAX_PIXELS: u64 = 32_000_000;
// Enough for ten minutes at 60 fps, or longer cartoons at lower frame rates.
pub const MAX_FRAMES: usize = 36_000;
pub const MAX_ANIMATION_MS: u64 = 20 * 60 * 1000;
const ANIMATION_TIMESCALE: u64 = 1000;
const DEFAULT_FRAME_DURATION_MS: u64 = 100;
// Cumulative decoded source pixels, not simultaneous memory allocation.
const MAX_ANIMATION_PIXELS: u64 = 100_000_000_000;
const ANIMATION_PROCESSING_SECS: u64 = 2 * 60 * 60;
const MAX_TOOL_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
pub struct ImageOptions {
    pub size: u32,
    pub crop: bool,
    pub quality: u8,
    pub choose_smaller: bool,
}

pub struct ProcessedImage {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub extension: &'static str,
}

impl ProcessedImage {
    fn avif(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            mime: "image/avif",
            extension: "avif",
        }
    }
}

/// Limit CPU-heavy conversions across all Actix workers. Keep the permit in the
/// blocking task so cancellation of the HTTP request cannot release it early.
pub async fn run_image_job<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let permit = image_slots()
        .acquire_owned()
        .await
        .map_err(|_| ApiError::Internal)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        job()
    })
    .await
    .map_err(|err| {
        log::error!("image worker failed: {err}");
        ApiError::Internal
    })?
}

fn image_slots() -> std::sync::Arc<tokio::sync::Semaphore> {
    static SLOTS: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    SLOTS
        .get_or_init(|| {
            // Each encoder uses two threads; leave CPU headroom and cap memory use.
            let logical_cpus = std::thread::available_parallelism()
                .map(|count| count.get())
                .unwrap_or(1);
            let slot_permits = (logical_cpus / 4).clamp(1, 8);
            std::sync::Arc::new(tokio::sync::Semaphore::new(slot_permits))
        })
        .clone()
}

/// For existing dedicated background threads (Shareplay), sharing the same CPU cap.
pub fn run_background_image_job<T>(
    job: impl FnOnce() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let started = std::time::Instant::now();
    let _permit = loop {
        if let Ok(permit) = image_slots().try_acquire_owned() {
            break permit;
        }
        if started.elapsed().as_secs() >= 60 {
            return Err(ApiError::Conflict("image workers busy".into()));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    job()
}

pub fn process_image(
    bytes: &[u8],
    filename: &str,
    options: ImageOptions,
) -> Result<ProcessedImage, ApiError> {
    if bytes.is_empty() {
        return Err(ApiError::BadRequest("empty image file".into()));
    }
    if let Some(result) = native_animation(bytes, options)? {
        return Ok(result);
    }
    let mime = infer::get(bytes).map(|kind| kind.mime_type());
    if mime == Some("image/avif") {
        process_avif(bytes, filename, options)
    } else if matches!(mime, Some("image/heif" | "image/heic" | "image/jxl")) {
        process_external_still(bytes, filename, options)
    } else {
        process_still_image(bytes, options)
    }
}

fn image_error(err: image::ImageError) -> ApiError {
    log::debug!("image decode failed: {err}");
    ApiError::BadRequest("invalid image or image exceeds processing limits".into())
}

fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(MAX_PIXELS * 8);
    limits
}

fn check_dimensions(width: u32, height: u32) -> Result<(), ApiError> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(ApiError::BadRequest("image exceeds pixel limit".into()));
    }
    Ok(())
}

fn resize(img: DynamicImage, options: ImageOptions) -> DynamicImage {
    if options.crop {
        img.resize_to_fill(options.size, options.size, FilterType::Lanczos3)
    } else if img.width() > options.size || img.height() > options.size {
        img.resize(options.size, options.size, FilterType::Lanczos3)
    } else {
        img
    }
}

fn encode_still(img: DynamicImage, options: ImageOptions) -> Result<ProcessedImage, ApiError> {
    let img = resize(img, options);
    let rgba = img.to_rgba8();
    let mut bytes = Vec::new();
    image::codecs::avif::AvifEncoder::new_with_speed_quality(&mut bytes, 6, options.quality)
        .with_num_threads(Some(2))
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(image_error)?;
    if options.choose_smaller {
        let mut png = Cursor::new(Vec::new());
        img.write_to(&mut png, ImageFormat::Png)
            .map_err(image_error)?;
        if png.get_ref().len() < bytes.len() {
            return Ok(ProcessedImage {
                bytes: png.into_inner(),
                mime: "image/png",
                extension: "png",
            });
        }
    }
    Ok(ProcessedImage::avif(bytes))
}

// Decode GIF/APNG/WebP with image-rs: FFmpeg builds often cannot decode
// animated WebP, and flattening these formats would silently lose animation.
fn native_animation(
    bytes: &[u8],
    options: ImageOptions,
) -> Result<Option<ProcessedImage>, ApiError> {
    let frames = match image::guess_format(bytes).ok() {
        Some(ImageFormat::Gif) => {
            let mut decoder =
                image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(image_error)?;
            check_dimensions(decoder.dimensions().0, decoder.dimensions().1)?;
            decoder.set_limits(limits()).map_err(image_error)?;
            Some(decoder.into_frames())
        }
        Some(ImageFormat::Png) => {
            let mut decoder =
                image::codecs::png::PngDecoder::new(Cursor::new(bytes)).map_err(image_error)?;
            check_dimensions(decoder.dimensions().0, decoder.dimensions().1)?;
            decoder.set_limits(limits()).map_err(image_error)?;
            if decoder.is_apng().map_err(image_error)? {
                Some(decoder.apng().map_err(image_error)?.into_frames())
            } else {
                None
            }
        }
        Some(ImageFormat::WebP) => {
            let mut decoder =
                image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).map_err(image_error)?;
            check_dimensions(decoder.dimensions().0, decoder.dimensions().1)?;
            decoder.set_limits(limits()).map_err(image_error)?;
            if decoder.has_animation() {
                Some(decoder.into_frames())
            } else {
                None
            }
        }
        _ => None,
    };
    let Some(frames) = frames else {
        return Ok(None);
    };
    let temp = ImageTempFiles::new("animation");
    std::fs::create_dir_all(&temp.frame_dir).map_err(|_| ApiError::Internal)?;
    let mut paths = Vec::new();
    let mut durations = Vec::new();
    let mut total_ms = 0;
    let mut total_pixels = 0;
    let started = std::time::Instant::now();
    let mut first = None;
    for (index, frame) in frames.enumerate() {
        if index >= MAX_FRAMES {
            return Err(ApiError::BadRequest("animation exceeds frame limit".into()));
        }
        let frame = frame.map_err(image_error)?;
        total_pixels += u64::from(frame.buffer().width()) * u64::from(frame.buffer().height());
        if total_pixels > MAX_ANIMATION_PIXELS
            || started.elapsed().as_secs() >= ANIMATION_PROCESSING_SECS
        {
            return Err(ApiError::BadRequest(
                "animation exceeds processing budget".into(),
            ));
        }
        let (num, den) = frame.delay().numer_denom_ms();
        let duration = ((num as f64 / den.max(1) as f64).round() as u64).max(1);
        total_ms += duration;
        if total_ms > MAX_ANIMATION_MS {
            return Err(ApiError::BadRequest(
                "animation exceeds duration limit".into(),
            ));
        }
        let img = resize(DynamicImage::ImageRgba8(frame.into_buffer()), options);
        if index == 0 {
            first = Some(img.clone());
        }
        let path = temp.frame_dir.join(format!("{index}.png"));
        img.save(&path).map_err(image_error)?;
        paths.push(path);
        durations.push(duration);
    }
    if paths.len() == 1 {
        return encode_still(first.unwrap(), options).map(Some);
    }
    if paths.is_empty() {
        return Err(ApiError::BadRequest("empty animation".into()));
    }
    encode_animated_avif(&paths, &durations, &temp.output, options)
        .map(|bytes| Some(ProcessedImage::avif(bytes)))
}

fn process_still_image(bytes: &[u8], options: ImageOptions) -> Result<ProcessedImage, ApiError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| ApiError::BadRequest("invalid image file".into()))?;
    reader.limits(limits());
    let mut decoder = reader.into_decoder().map_err(image_error)?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height)?;
    let orientation = decoder.orientation().map_err(image_error)?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(image_error)?;
    img.apply_orientation(orientation);
    encode_still(img, options)
}

// Retain the previous avatar fallback for image formats outside image-rs.
// Decode to RGBA PNG so alpha isn't lost through an intermediate yuv420p AVIF.
fn process_external_still(
    bytes: &[u8],
    filename: &str,
    options: ImageOptions,
) -> Result<ProcessedImage, ApiError> {
    let temp = ImageTempFiles::new(filename);
    std::fs::write(&temp.input, bytes).map_err(|_| ApiError::Internal)?;
    std::fs::create_dir_all(&temp.frame_dir).map_err(|_| ApiError::Internal)?;
    let probe = run_command(
        Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height",
                "-of",
                "json",
            ])
            .arg(&temp.input),
    )
    .map_err(|_| ApiError::BadRequest("this image format requires ffprobe and ffmpeg".into()))?;
    let info: serde_json::Value = serde_json::from_slice(&probe.stdout)
        .map_err(|_| ApiError::BadRequest("invalid image file".into()))?;
    let width = info["streams"][0]["width"]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0);
    let height = info["streams"][0]["height"]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0);
    check_dimensions(width, height)?;
    if width > 8192 || height > 8192 {
        return Err(ApiError::BadRequest("image exceeds dimension limit".into()));
    }
    let png = temp.frame_dir.join("still.png");
    let output = run_command(
        Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-threads", "2", "-i"])
            .arg(&temp.input)
            .args(["-frames:v", "1", "-threads", "2", "-pix_fmt", "rgba"])
            .arg(&png),
    )
    .map_err(|_| ApiError::BadRequest("this image format requires ffmpeg".into()))?;
    if !output.status.success() {
        return Err(ApiError::BadRequest(
            "invalid or unsupported image file".into(),
        ));
    }
    process_still_image(
        &std::fs::read(png).map_err(|_| ApiError::Internal)?,
        options,
    )
}

fn decode_avif(input: &Path, output: &Path, index: usize) -> Result<(), ApiError> {
    let result = run_command(
        Command::new("avifdec")
            .args([
                "--jobs",
                "2",
                "--size-limit",
                "32000000",
                "--dimension-limit",
                "8192",
                "--index",
                &index.to_string(),
            ])
            .arg(input)
            .arg(output),
    )
    .map_err(|err| {
        log::error!("avifdec: {err}");
        ApiError::BadRequest("AVIF decoding requires avifdec".into())
    })?;
    if !result.status.success() {
        return Err(ApiError::BadRequest("invalid AVIF image".into()));
    }
    Ok(())
}

fn process_avif(
    bytes: &[u8],
    filename: &str,
    options: ImageOptions,
) -> Result<ProcessedImage, ApiError> {
    let temp = ImageTempFiles::new(filename);
    std::fs::write(&temp.input, bytes).map_err(|_| ApiError::Internal)?;
    std::fs::create_dir_all(&temp.frame_dir).map_err(|_| ApiError::Internal)?;
    let is_sequence = bytes.windows(4).take(4096).any(|brand| brand == b"avis");
    let durations = if is_sequence {
        probe_avif_durations(&temp.input)?
    } else {
        vec![100]
    };
    let started = std::time::Instant::now();
    let mut paths = Vec::new();
    let mut total_pixels = 0;
    // Decode and resize one frame at a time, rather than extracting potentially
    // gigabytes of full-resolution PNGs before applying limits.
    for index in 0..durations.len() {
        if started.elapsed().as_secs() >= ANIMATION_PROCESSING_SECS {
            return Err(ApiError::BadRequest(
                "animation exceeds processing budget".into(),
            ));
        }
        let path = temp.frame_dir.join(format!("{index}.png"));
        decode_avif(&temp.input, &path, index)?;
        let bytes = std::fs::read(&path).map_err(|_| ApiError::Internal)?;
        let mut reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|_| ApiError::Internal)?;
        reader.limits(limits());
        let img = reader.decode().map_err(image_error)?;
        total_pixels += u64::from(img.width()) * u64::from(img.height());
        if total_pixels > MAX_ANIMATION_PIXELS {
            return Err(ApiError::BadRequest(
                "animation exceeds pixel budget".into(),
            ));
        }
        if durations.len() == 1 {
            return encode_still(img, options);
        }
        resize(img, options).save(&path).map_err(image_error)?;
        paths.push(path);
    }
    encode_animated_avif(&paths, &durations, &temp.output, options).map(ProcessedImage::avif)
}

fn encode_animated_avif(
    frame_paths: &[PathBuf],
    durations: &[u64],
    output_path: &Path,
    options: ImageOptions,
) -> Result<Vec<u8>, ApiError> {
    if durations.iter().sum::<u64>() > MAX_ANIMATION_MS {
        return Err(ApiError::BadRequest(
            "animation exceeds duration limit".into(),
        ));
    }

    let mut command = Command::new("avifenc");
    command
        .arg("--jobs")
        .arg("2")
        .arg("--qcolor")
        .arg(options.quality.to_string())
        .arg("--qalpha")
        .arg("100")
        .arg("--speed")
        .arg("6")
        .arg("--depth")
        .arg("8")
        .arg("--yuv")
        .arg("420")
        .arg("--timescale")
        .arg(ANIMATION_TIMESCALE.to_string())
        .arg("--repetition-count")
        .arg("infinite")
        .arg("--ignore-exif")
        .arg("--ignore-xmp")
        .arg("--ignore-profile");

    // Relative, short filenames keep long sequences below OS argument limits.
    let frame_dir = frame_paths
        .first()
        .and_then(|path| path.parent())
        .ok_or(ApiError::Internal)?;
    command.current_dir(frame_dir);
    let mut previous_duration = None;
    for (path, duration) in frame_paths.iter().zip(durations.iter()) {
        if previous_duration != Some(duration) {
            command.arg("--duration").arg(duration.to_string());
            previous_duration = Some(duration);
        }
        command.arg(path.file_name().ok_or(ApiError::Internal)?);
    }
    command.arg(output_path);

    let output = run_command_with_timeout(
        &mut command,
        std::time::Duration::from_secs(ANIMATION_PROCESSING_SECS),
    )
    .map_err(|err| {
        log::error!("failed to run avifenc for animated image: {err:?}");
        ApiError::BadRequest("animated images require avifenc".into())
    })?;

    if !output.status.success() {
        log::error!(
            "avifenc animated image conversion failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return Err(ApiError::BadRequest("invalid animated image".into()));
    }

    let bytes = std::fs::read(output_path).map_err(|err| {
        log::error!("failed to read temporary animated image avif: {err:?}");
        ApiError::Internal
    })?;
    if bytes.is_empty() {
        return Err(ApiError::Internal);
    }
    Ok(bytes)
}

#[derive(Deserialize)]
struct ProbeJson {
    #[serde(default)]
    streams: Vec<ProbeStream>,
    #[serde(default)]
    packets: Vec<ProbePacket>,
}

#[derive(Deserialize)]
struct ProbeStream {
    index: u32,
    nb_frames: String,
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
struct ProbePacket {
    stream_index: u32,
    pts_time: Option<String>,
    duration_time: Option<String>,
}

fn probe_avif_durations(input: &Path) -> Result<Vec<u64>, ApiError> {
    let output = run_command(
        Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-threads",
                "2",
                "-select_streams",
                "v",
                "-show_entries",
                "stream=index,width,height,nb_frames:packet=stream_index,pts_time,duration_time",
                "-of",
                "json",
            ])
            .arg(input),
    )
    .map_err(|err| {
        log::warn!("ffprobe: {err}");
        ApiError::BadRequest("animated AVIF decoding requires ffprobe".into())
    })?;
    let invalid = || ApiError::BadRequest("invalid or oversized AVIF animation".into());
    if !output.status.success() {
        return Err(invalid());
    }
    let probe: ProbeJson = serde_json::from_slice(&output.stdout).map_err(|_| invalid())?;
    // AVIF may expose cover and alpha images before its animation track.
    // Select the longest sequence rather than assuming v:0 is the animation.
    let stream = probe
        .streams
        .iter()
        .max_by_key(|stream| stream.nb_frames.parse::<usize>().unwrap_or(0))
        .ok_or_else(invalid)?;
    let frames: Vec<_> = probe
        .packets
        .iter()
        .filter(|frame| frame.stream_index == stream.index)
        .collect();
    check_dimensions(stream.width, stream.height)?;
    let count: usize = stream.nb_frames.parse().map_err(|_| invalid())?;
    if count == 0
        || count > MAX_FRAMES
        || u64::from(stream.width) * u64::from(stream.height) * count as u64 > MAX_ANIMATION_PIXELS
    {
        return Err(invalid());
    }
    let seconds = |value: &Option<String>| {
        value
            .as_deref()
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite())
    };
    let mut durations = Vec::new();
    for index in 0..count {
        let frame = frames.get(index);
        let duration = frame
            .and_then(|frame| seconds(&frame.duration_time))
            .or_else(|| {
                let start = seconds(&frame?.pts_time)?;
                let end = seconds(&frames.get(index + 1)?.pts_time)?;
                Some(end - start)
            })
            .filter(|duration| *duration > 0.0)
            .map(|duration| (duration * ANIMATION_TIMESCALE as f64).round() as u64)
            .unwrap_or_else(|| {
                durations
                    .last()
                    .copied()
                    .unwrap_or(DEFAULT_FRAME_DURATION_MS)
            })
            .max(1);
        durations.push(duration);
    }
    if durations
        .iter()
        .try_fold(0u64, |sum, value| sum.checked_add(*value))
        .is_none_or(|sum| sum > MAX_ANIMATION_MS)
    {
        return Err(invalid());
    }
    Ok(durations)
}

struct ImageTempFiles {
    input: PathBuf,
    output: PathBuf,
    frame_dir: PathBuf,
}

impl ImageTempFiles {
    fn new(original_filename: &str) -> Self {
        let id = uuid::Uuid::new_v4();
        let ext = Path::new(original_filename)
            .extension()
            .and_then(|value| value.to_str())
            .filter(|value| !value.is_empty())
            .unwrap_or("img");
        let dir = std::env::temp_dir();
        Self {
            input: dir.join(format!("stuffchat-image-{id}.{ext}")),
            output: dir.join(format!("stuffchat-image-{id}.avif")),
            frame_dir: dir.join(format!("stuffchat-image-{id}-frames")),
        }
    }
}

impl Drop for ImageTempFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.input);
        let _ = std::fs::remove_file(&self.output);
        let _ = std::fs::remove_dir_all(&self.frame_dir);
    }
}

/// Atomic publication prevents readers observing partially written derivatives.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    let parent = path.parent().ok_or(ApiError::Internal)?;
    std::fs::create_dir_all(parent).map_err(|_| ApiError::Internal)?;
    let temp = parent.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let result = std::fs::write(&temp, bytes).and_then(|_| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|err| {
        log::error!("image file write: {err}");
        ApiError::Internal
    })
}

// Use files for output so a full pipe cannot deadlock a subprocess. Kill and
// reap on timeout before temporary files are removed.
fn run_command(command: &mut Command) -> std::io::Result<std::process::Output> {
    run_command_with_timeout(command, std::time::Duration::from_secs(60))
}

fn run_command_with_timeout(
    command: &mut Command,
    timeout: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    use std::{
        fs::File,
        io::Read,
        process::Stdio,
        time::{Duration, Instant},
    };
    let temp = ImageTempFiles::new("command");
    let stdout = File::create(&temp.input)?;
    let stderr = File::create(&temp.output)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()?;
    let start = Instant::now();
    let status = loop {
        if std::fs::metadata(&temp.input).is_ok_and(|meta| meta.len() > MAX_TOOL_OUTPUT_BYTES)
            || std::fs::metadata(&temp.output).is_ok_and(|meta| meta.len() > MAX_TOOL_OUTPUT_BYTES)
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other("image tool output limit exceeded"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(20)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().unwrap_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::TimedOut, "image tool timed out")
                }));
            }
        }
    };
    let mut stdout = Vec::new();
    File::open(&temp.input)?
        .take(MAX_TOOL_OUTPUT_BYTES)
        .read_to_end(&mut stdout)?;
    let mut stderr = Vec::new();
    File::open(&temp.output)?
        .take(MAX_TOOL_OUTPUT_BYTES)
        .read_to_end(&mut stderr)?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Shared bounded lock table for lazy derivative generation.
pub async fn derivative_lock(key: &str) -> tokio::sync::MutexGuard<'static, ()> {
    use std::hash::{Hash, Hasher};
    static LOCKS: std::sync::OnceLock<Vec<tokio::sync::Mutex<()>>> = std::sync::OnceLock::new();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hash);
    let locks = LOCKS.get_or_init(|| (0..64).map(|_| tokio::sync::Mutex::new(())).collect());
    locks[hash.finish() as usize % locks.len()].lock().await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn timed_out_process_is_terminated_and_reaped() {
        let start = std::time::Instant::now();
        let error = run_command_with_timeout(
            Command::new("sleep").arg("5"),
            std::time::Duration::from_millis(30),
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }
}
