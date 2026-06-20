use crate::{config::Config, errors::ApiError};
use image::ImageEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader};
use std::io::Cursor;
use std::path::{Path, PathBuf};

pub const THUMBNAIL_DIR_NAME: &str = "thumbnails";
pub const THUMBNAIL_MAX_DIMENSION: u32 = 800;
pub const THUMBNAIL_QUALITY: u8 = 65;
pub const THUMBNAIL_MIME_TYPE: &str = "image/avif";

pub fn thumbnails_dir(cfg: &Config) -> PathBuf {
    Path::new(&cfg.uploads_dir).join(THUMBNAIL_DIR_NAME)
}

pub fn thumbnail_path(cfg: &Config, file_id: &str) -> PathBuf {
    thumbnails_dir(cfg).join(format!("{file_id}.avif"))
}

pub fn is_thumbnail_source_mime(mime_type: Option<&str>) -> bool {
    matches!(mime_type, Some("image/png" | "image/jpeg"))
}

pub fn create_thumbnail_file(
    cfg: &Config,
    file_id: &str,
    mime_type: Option<&str>,
    data: &[u8],
) -> Result<bool, ApiError> {
    if !is_thumbnail_source_mime(mime_type) {
        return Ok(false);
    }

    let bytes = create_thumbnail_bytes(data)?;
    let dir = thumbnails_dir(cfg);
    std::fs::create_dir_all(&dir).map_err(|err| {
        log::error!("failed to create thumbnail directory: {err:?}");
        ApiError::Internal
    })?;
    std::fs::write(thumbnail_path(cfg, file_id), bytes).map_err(|err| {
        log::error!("failed to write thumbnail: {err:?}");
        ApiError::Internal
    })?;
    Ok(true)
}

pub fn create_thumbnail_bytes(data: &[u8]) -> Result<Vec<u8>, ApiError> {
    let (mut img, orientation) = load_image_with_orientation(data).map_err(|err| {
        log::error!("thumbnail source decode failed: {err:?}");
        ApiError::BadRequest("invalid image file".into())
    })?;
    img.apply_orientation(orientation);

    let (width, height) = img.dimensions();
    let resized = if width > THUMBNAIL_MAX_DIMENSION || height > THUMBNAIL_MAX_DIMENSION {
        img.resize(
            THUMBNAIL_MAX_DIMENSION,
            THUMBNAIL_MAX_DIMENSION,
            FilterType::Lanczos3,
        )
    } else {
        img
    };
    let (thumb_width, thumb_height) = resized.dimensions();
    let rgba = resized.to_rgba8();

    let mut output = Vec::new();
    {
        let encoder = image::codecs::avif::AvifEncoder::new_with_speed_quality(
            &mut output,
            6,
            THUMBNAIL_QUALITY,
        );
        encoder
            .write_image(
                rgba.as_raw(),
                thumb_width,
                thumb_height,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|err| {
                log::error!("thumbnail avif encode failed: {err:?}");
                ApiError::Internal
            })?;
    }

    Ok(output)
}

fn load_image_with_orientation(data: &[u8]) -> image::ImageResult<(DynamicImage, Orientation)> {
    let reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let image = DynamicImage::from_decoder(decoder)?;
    Ok((image, orientation))
}
