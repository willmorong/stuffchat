use crate::{
    errors::ApiError,
    image_processing::{ImageOptions, ProcessedImage, process_image},
};

pub const AVATAR_SIZE: u32 = 1024;
pub const AVATAR_ORIGINAL_NAME: &str = "avatar.avif";
pub const AVATAR_MIME_TYPE: &str = "image/avif";

pub fn process_avatar_upload(bytes: &[u8], filename: &str) -> Result<ProcessedImage, ApiError> {
    process_image(
        bytes,
        filename,
        ImageOptions {
            size: AVATAR_SIZE,
            crop: true,
            quality: 80,
            choose_smaller: false,
        },
    )
}
