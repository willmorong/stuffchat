mod common;

use actix_web::{App, http::StatusCode, test, web};
use common::{auth_token, grant_role, insert_channel, insert_user, test_context};
use image::ImageEncoder;
use serde_json::Value;
use std::io::Cursor;
use stuffchat::models::role::{PERM_POST_MESSAGES, PERM_UPLOAD_FILES};

const MULTIPART_BOUNDARY: &str = "----stuffchat-preview-boundary";

fn wide_png_bytes() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(1600, 400, image::Rgba([40, 140, 220, 255]));
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode png fixture");
    out.into_inner()
}

fn exif_orientation_bytes(orientation: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MM");
    bytes.extend_from_slice(&42u16.to_be_bytes());
    bytes.extend_from_slice(&8u32.to_be_bytes());
    bytes.extend_from_slice(&1u16.to_be_bytes());
    bytes.extend_from_slice(&0x0112u16.to_be_bytes());
    bytes.extend_from_slice(&3u16.to_be_bytes());
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&orientation.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes());
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes
}

fn portrait_jpeg_with_rotate_90_exif() -> Vec<u8> {
    let image = image::RgbImage::from_pixel(400, 1600, image::Rgb([220, 120, 40]));
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
    encoder
        .set_exif_metadata(exif_orientation_bytes(6))
        .expect("set jpeg exif");
    encoder
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .expect("encode jpeg fixture");
    out
}

fn multipart_file(filename: &str, content_type: &str, content: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{MULTIPART_BOUNDARY}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(content);
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{MULTIPART_BOUNDARY}--\r\n").as_bytes());
    body
}

fn avif_ispe_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    for index in 4..bytes.len().saturating_sub(16) {
        if bytes.get(index..index + 4) != Some(&b"ispe"[..]) {
            continue;
        }
        let width = u32::from_be_bytes(bytes.get(index + 8..index + 12)?.try_into().ok()?);
        let height = u32::from_be_bytes(bytes.get(index + 12..index + 16)?.try_into().ok()?);
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }
    None
}

async fn grant_file_and_message_permissions(db: &stuffchat::db::Db, user_id: &str) {
    sqlx::query("INSERT INTO roles(id, name, permissions, created_at) VALUES (?, ?, ?, ?)")
        .bind("preview-role")
        .bind("preview-role")
        .bind(PERM_UPLOAD_FILES | PERM_POST_MESSAGES)
        .bind(chrono::Utc::now())
        .execute(&db.0)
        .await
        .expect("insert preview role");
    grant_role(db, user_id, "preview-role").await;
}

#[actix_web::test]
async fn thumbnail_applies_jpeg_exif_orientation_before_resizing() {
    let thumbnail_bytes =
        stuffchat::thumbnail::create_thumbnail_bytes(&portrait_jpeg_with_rotate_90_exif())
            .expect("create oriented jpeg thumbnail");

    assert_eq!(thumbnail_bytes.get(4..12), Some(&b"ftypavif"[..]));
    assert_eq!(avif_ispe_dimensions(&thumbnail_bytes), Some((800, 200)));
}

#[actix_web::test]
async fn png_message_attachment_preview_is_stored_and_served_as_avif() {
    let ctx = test_context().await;
    std::fs::create_dir_all(&ctx.cfg.uploads_dir).expect("create uploads dir");
    insert_user(&ctx.db, "preview-user", "previewuser").await;
    insert_channel(&ctx.db, "preview-channel", "preview", "preview-user", false).await;
    grant_file_and_message_permissions(&ctx.db, "preview-user").await;
    let token = auth_token(&ctx.cfg, "preview-user");
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(ctx.cfg.clone()))
            .app_data(web::Data::new(ctx.db.clone()))
            .app_data(web::Data::new(ctx.chat_server.clone()))
            .app_data(web::Data::new(None::<stuffchat::push::PushRelayRuntime>))
            .configure(|cfg| stuffchat::app::configure(cfg, true)),
    )
    .await;

    let upload_response: Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::post()
            .uri("/api/files")
            .insert_header(("Authorization", format!("Bearer {token}")))
            .insert_header((
                "Content-Type",
                format!("multipart/form-data; boundary={MULTIPART_BOUNDARY}"),
            ))
            .set_payload(multipart_file("wide.png", "image/png", &wide_png_bytes()))
            .to_request(),
    )
    .await;
    let file_id = upload_response["file_id"].as_str().expect("file id");

    let thumbnail_path = stuffchat::thumbnail::thumbnail_path(&ctx.cfg, file_id, "avif");
    assert!(thumbnail_path.exists());
    let thumbnail_bytes = std::fs::read(&thumbnail_path).expect("read thumbnail");
    assert_eq!(thumbnail_bytes.get(4..12), Some(&b"ftypavif"[..]));
    assert_eq!(avif_ispe_dimensions(&thumbnail_bytes), Some((800, 200)));

    let message_response: Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::post()
            .uri("/api/channels/preview-channel/messages")
            .insert_header(("Authorization", format!("Bearer {token}")))
            .set_json(serde_json::json!({
                "file_id": file_id
            }))
            .to_request(),
    )
    .await;
    let message_id = message_response["id"].as_str().expect("message id");

    let preview_response = test::call_service(
        &app,
        test::TestRequest::get()
            .uri(&format!("/api/messages/{message_id}/preview"))
            .insert_header(("Authorization", format!("Bearer {token}")))
            .to_request(),
    )
    .await;
    assert_eq!(preview_response.status(), StatusCode::OK);
    assert_eq!(
        preview_response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some(stuffchat::thumbnail::THUMBNAIL_MIME_TYPE)
    );
}
