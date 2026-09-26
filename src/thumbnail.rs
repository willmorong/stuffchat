use crate::{
    config::Config,
    errors::ApiError,
    image_processing::{ImageOptions, atomic_write, process_image, run_image_job},
};
use std::path::{Path, PathBuf};

pub const THUMBNAIL_DIR_NAME: &str = "thumbnails";
pub const THUMBNAIL_MAX_DIMENSION: u32 = 800;
pub const THUMBNAIL_QUALITY: u8 = 65;
pub const THUMBNAIL_MIME_TYPE: &str = "image/avif";
pub const THUMBNAIL_CACHE_EXTENSIONS: [&str; 3] = ["avif", "png", "original"];

pub fn thumbnails_dir(cfg: &Config) -> PathBuf {
    Path::new(&cfg.uploads_dir).join(THUMBNAIL_DIR_NAME)
}

pub fn thumbnail_path(cfg: &Config, file_id: &str, extension: &str) -> PathBuf {
    // Distinguish these from legacy {id}.avif previews, which could flatten
    // animation, without nesting the cache in a version directory.
    thumbnails_dir(cfg).join(format!("{file_id}-preview.{extension}"))
}

pub fn is_thumbnail_source_mime(mime: Option<&str>) -> bool {
    matches!(
        mime,
        Some(
            "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "image/avif"
                | "image/bmp"
                | "image/x-ms-bmp"
                | "image/tiff"
                | "image/vnd.microsoft.icon"
                | "image/x-icon"
                | "image/heif"
                | "image/heic"
                | "image/jxl"
        )
    )
}

pub fn preview_url(message_id: &str, mime: Option<&str>) -> Option<String> {
    is_thumbnail_source_mime(mime).then(|| format!("/api/messages/{message_id}/preview"))
}

pub fn create_thumbnail_file(
    cfg: &Config,
    file_id: &str,
    mime: Option<&str>,
    data: &[u8],
) -> Result<bool, ApiError> {
    if !is_thumbnail_source_mime(mime) {
        return Ok(false);
    }
    let result = process_image(
        data,
        "attachment",
        ImageOptions {
            size: THUMBNAIL_MAX_DIMENSION,
            crop: false,
            quality: THUMBNAIL_QUALITY,
            choose_smaller: true,
        },
    );
    // A separate .original marker caches fallback decisions without creating
    // empty files with image extensions.
    let (extension, bytes) = match result {
        Ok(image)
            if image.bytes.len() < data.len()
                || !matches!(
                    mime,
                    Some("image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif")
                ) =>
        {
            (image.extension, image.bytes)
        }
        Ok(_) => ("original", Vec::new()),
        Err(err) => {
            log::warn!("preview unavailable for {file_id}: {err}");
            ("original", Vec::new())
        }
    };
    atomic_write(&thumbnail_path(cfg, file_id, extension), &bytes)?;
    Ok(true)
}

pub fn create_thumbnail_bytes(data: &[u8]) -> Result<Vec<u8>, ApiError> {
    process_image(
        data,
        "attachment",
        ImageOptions {
            size: THUMBNAIL_MAX_DIMENSION,
            crop: false,
            quality: THUMBNAIL_QUALITY,
            choose_smaller: false,
        },
    )
    .map(|image| image.bytes)
}

/// Serialize lazy generation by file ID, then run all disk/codec work off the
/// async worker. Striped locks bound bookkeeping even for arbitrary IDs.
pub async fn ensure_thumbnail(
    cfg: Config,
    file_id: String,
    mime: Option<String>,
    source: PathBuf,
) -> Result<(PathBuf, Option<String>), ApiError> {
    let _lock = crate::image_processing::derivative_lock(&file_id).await;
    run_image_job(move || {
        let cached = || {
            THUMBNAIL_CACHE_EXTENSIONS.iter().find_map(|extension| {
                let path = thumbnail_path(&cfg, &file_id, extension);
                path.is_file().then_some((path, *extension))
            })
        };
        if cached().is_none() {
            let bytes = std::fs::read(&source).map_err(|_| ApiError::NotFound)?;
            if let Err(err) = create_thumbnail_file(&cfg, &file_id, mime.as_deref(), &bytes) {
                log::warn!("preview cache write failed: {err}");
                return Ok((source, mime));
            }
        }
        let Some((path, extension)) = cached() else {
            return Ok((source, mime));
        };
        if extension == "original" {
            return Ok((source, mime));
        }
        Ok((path, Some(format!("image/{extension}"))))
    })
    .await
}
