mod common;

use actix_web::{App, http::StatusCode, test, web};
use common::{auth_token, grant_role, insert_channel, insert_user, test_context};
use image::{Delay, DynamicImage, Frame, ImageFormat, Rgba, RgbaImage};
use serde_json::Value;
use std::{io::Cursor, path::Path, process::Command};
use stuffchat::image_processing::{ImageOptions, process_image};
use stuffchat::models::role::{PERM_MANAGE_EMOJIS, PERM_POST_MESSAGES, PERM_UPLOAD_FILES};

macro_rules! app {
    ($ctx:expr) => {
        test::init_service(
            App::new()
                .app_data(web::Data::new($ctx.cfg.clone()))
                .app_data(web::Data::new($ctx.db.clone()))
                .app_data(web::Data::new($ctx.chat_server.clone()))
                .app_data(web::Data::new(None::<stuffchat::push::PushRelayRuntime>))
                .configure(|cfg| stuffchat::app::configure(cfg, true)),
        )
        .await
    };
}

fn options(size: u32) -> ImageOptions {
    ImageOptions {
        size,
        crop: false,
        quality: 65,
        choose_smaller: true,
    }
}

fn still(format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::from_pixel(16, 8, Rgba([80, 120, 240, 255])))
        .write_to(&mut out, format)
        .unwrap();
    out.into_inner()
}

fn gif(frame_count: usize) -> Vec<u8> {
    gif_with_delays(frame_count, |i| 100 + 100 * (i % 2) as u32)
}

fn gif_with_delays(frame_count: usize, delay: impl Fn(usize) -> u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .unwrap();
        for i in 0..frame_count {
            let mut pixels = RgbaImage::from_pixel(16, 8, Rgba([80, (i * 50) as u8, 240, 255]));
            pixels.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
            encoder
                .encode_frame(Frame::from_parts(
                    pixels,
                    0,
                    0,
                    Delay::from_numer_denom_ms(delay(i), 1),
                ))
                .unwrap();
        }
    }
    bytes
}

fn tools_available() -> bool {
    ["avifenc", "avifdec", "ffprobe"].iter().all(|tool| {
        Command::new(tool)
            .arg(if *tool == "ffprobe" {
                "-version"
            } else {
                "--version"
            })
            .output()
            .is_ok_and(|out| out.status.success())
    })
}

fn assert_animation(path: &Path, width: u32, height: u32) {
    assert_animation_duration(path, width, height, 0.3);
}

fn assert_animation_duration(path: &Path, width: u32, height: u32, expected_seconds: f64) {
    assert_animation_metadata(path, width, height, expected_seconds, 2);
}

fn assert_animation_metadata(
    path: &Path,
    width: u32,
    height: u32,
    expected_seconds: f64,
    frames: usize,
) {
    let output = Command::new("avifdec")
        .arg("--info")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let info = String::from_utf8_lossy(&output.stdout);
    assert!(
        info.contains(&format!("Image Sequence Frames: ({frames}")),
        "{info}"
    );
    assert!(info.contains(&format!("{width}x{height}")), "{info}");
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v",
            "-show_entries",
            "stream=duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    let info: Value = serde_json::from_slice(&output.stdout).unwrap();
    let duration = info["streams"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|stream| stream["duration"].as_str()?.parse::<f64>().ok())
        .fold(0.0_f64, f64::max);
    assert!((duration - expected_seconds).abs() < 0.01, "{duration}");
}

fn multipart(name: Option<&str>, filename: &str, bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    if let Some(name) = name {
        body.extend_from_slice(
            format!("--images\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\n{name}\r\n")
                .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--images\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n--images--\r\n");
    body
}

async fn setup(ctx: &common::TestContext) -> String {
    insert_user(&ctx.db, "image-user", "images").await;
    insert_channel(&ctx.db, "images", "images", "image-user", false).await;
    sqlx::query(
        "INSERT INTO roles(id, name, permissions, created_at) VALUES ('images', 'images', ?, ?)",
    )
    .bind(PERM_MANAGE_EMOJIS | PERM_POST_MESSAGES | PERM_UPLOAD_FILES)
    .bind(chrono::Utc::now())
    .execute(&ctx.db.0)
    .await
    .unwrap();
    grant_role(&ctx.db, "image-user", "images").await;
    auth_token(&ctx.cfg, "image-user")
}

#[actix_web::test]
async fn animation_roundtrip_preserves_timing_alpha_and_dimensions() {
    if !tools_available() {
        eprintln!("skipping: install avifenc, avifdec and ffprobe");
        return;
    }
    let ctx = test_context().await;
    let avif = process_image(&gif(2), "unknown.bin", options(16)).unwrap();
    assert_eq!(avif.mime, "image/avif");
    let path = ctx.root_dir.join("animation.avif");
    std::fs::write(&path, avif.bytes).unwrap();
    assert_animation(&path, 16, 8);
    let smaller = process_image(&std::fs::read(&path).unwrap(), "unknown.bin", options(8)).unwrap();
    std::fs::write(&path, smaller.bytes).unwrap();
    assert_animation(&path, 8, 4);
    let png = ctx.root_dir.join("decoded.png");
    let result = Command::new("avifdec")
        .arg(&path)
        .arg(&png)
        .output()
        .unwrap();
    assert!(result.status.success());
    let image = image::open(png).unwrap().to_rgba8();
    assert!(image.pixels().any(|pixel| pixel[3] < 255), "alpha lost");
}

#[actix_web::test]
async fn gif_apng_and_webp_are_not_flattened() {
    if !tools_available() {
        eprintln!("skipping: install image tools");
        return;
    }
    let ctx = test_context().await;
    let source = ctx.root_dir.join("source.gif");
    std::fs::write(&source, gif(2)).unwrap();
    for extension in ["png", "webp"] {
        let target = ctx.root_dir.join(format!("animation.{extension}"));
        let mut command = Command::new("ffmpeg");
        command.args(["-v", "error", "-y"]).arg("-i").arg(&source);
        if extension == "png" {
            command.args(["-f", "apng", "-plays", "0", "-final_delay", "1/5"]);
        } else {
            command.args(["-c:v", "libwebp_anim", "-lossless", "1", "-loop", "0"]);
        }
        let output = command.arg(&target).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let avif = process_image(&std::fs::read(target).unwrap(), "image", options(16)).unwrap();
        assert_eq!(avif.mime, "image/avif");
        let path = ctx.root_dir.join(format!("{extension}.avif"));
        std::fs::write(&path, avif.bytes).unwrap();
        // FFmpeg's WebP muxer repeats the preceding delay for the final
        // frame, giving this fixture 100+100ms; APNG's final_delay is explicit.
        assert_animation_duration(&path, 16, 8, if extension == "png" { 0.3 } else { 0.2 });
    }
}

#[actix_web::test]
async fn long_animations_exceeding_previous_limits_convert() {
    if !tools_available() {
        eprintln!("skipping: install image tools");
        return;
    }
    let ctx = test_context().await;
    // Ten minutes at 20 fps exercises long argument lists and encoder logs.
    // Keep resolution small so this stays practical as a regression test.
    let image = process_image(&gif_with_delays(12_000, |_| 50), "long.gif", options(16)).unwrap();
    assert_eq!(image.mime, "image/avif");
    let path = ctx.root_dir.join("many-frames.avif");
    std::fs::write(&path, image.bytes).unwrap();
    assert_animation_metadata(&path, 16, 8, 600.0, 12_000);
    // Ten minutes of playback, including an AVIF decode/re-encode roundtrip.
    let image =
        process_image(&gif_with_delays(2, |_| 300_000), "cartoon.gif", options(16)).unwrap();
    let path = ctx.root_dir.join("cartoon.avif");
    std::fs::write(&path, &image.bytes).unwrap();
    assert_animation_duration(&path, 16, 8, 600.0);
    let image = process_image(&image.bytes, "cartoon.avif", options(8)).unwrap();
    std::fs::write(&path, image.bytes).unwrap();
    assert_animation_duration(&path, 8, 4, 600.0);
}

#[actix_web::test]
async fn oversized_animation_is_rejected_and_small_png_is_not_inflated() {
    let result = process_image(&gif_with_delays(3, |_| 600_000), "x.gif", options(16));
    assert!(result.is_err());
    let result = process_image(&still(ImageFormat::Png), "x.png", options(16)).unwrap();
    assert_eq!(result.mime, "image/png");
}

#[actix_web::test]
async fn emoji_upload_accepts_avif_preserves_animation_and_revalidates_cache() {
    if !tools_available() {
        eprintln!("skipping: install image tools");
        return;
    }
    let ctx = test_context().await;
    let token = setup(&ctx).await;
    let app = app!(ctx);
    let avif = process_image(&gif(2), "x.gif", options(16)).unwrap().bytes;
    for (name, source) in [("still", still(ImageFormat::Png)), ("animated", avif)] {
        let response = test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/api/emojis")
                .insert_header(("Authorization", format!("Bearer {token}")))
                .insert_header(("Content-Type", "multipart/form-data; boundary=images"))
                .set_payload(multipart(Some(name), "image.bin", &source))
                .to_request(),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&test::read_body(response).await)
        );
        let url = format!("/emojis/{name}/image");
        let response =
            test::call_service(&app, test::TestRequest::get().uri(&url).to_request()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get("cache-control").unwrap(),
            "public, no-cache"
        );
        let etag = response.headers().get("etag").unwrap().clone();
        let bytes = test::read_body(response).await;
        if name == "animated" {
            let path = ctx.root_dir.join("emoji.avif");
            std::fs::write(&path, bytes).unwrap();
            assert_animation(&path, 16, 8);
        }
        let cached = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&url)
                .insert_header(("If-None-Match", etag.clone()))
                .to_request(),
        )
        .await;
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        let deleted = test::call_service(
            &app,
            test::TestRequest::delete()
                .uri(&format!("/api/emojis/{name}"))
                .insert_header(("Authorization", format!("Bearer {token}")))
                .to_request(),
        )
        .await;
        assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
        let deleted = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&url)
                .insert_header(("If-None-Match", etag))
                .to_request(),
        )
        .await;
        assert_eq!(deleted.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(
        std::fs::read_dir(Path::new(&ctx.cfg.uploads_dir).join("emojis"))
            .unwrap()
            .count(),
        2,
        "only processed emojis should be stored"
    );
}

#[actix_web::test]
async fn attachments_keep_originals_advertise_previews_and_recheck_access() {
    let ctx = test_context().await;
    let token = setup(&ctx).await;
    let app = app!(ctx);
    // A misleading extension must not suppress the preview. Malformed PNGs
    // must still be downloadable even though preview generation fails.
    for (filename, source) in [
        ("image.bin", still(ImageFormat::WebP)),
        ("bad.png", b"\x89PNG\r\n\x1a\ninvalid".to_vec()),
    ] {
        let response = test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/api/files")
                .insert_header(("Authorization", format!("Bearer {token}")))
                .insert_header(("Content-Type", "multipart/form-data; boundary=images"))
                .set_payload(multipart(None, filename, &source))
                .to_request(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let file: Value = test::read_body_json(response).await;
        let id = file["file_id"].as_str().unwrap();
        let original = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/files/{id}/{filename}"))
                .to_request(),
        )
        .await;
        assert_eq!(test::read_body(original).await.as_ref(), source.as_slice());
        let created: Value = test::call_and_read_body_json(
            &app,
            test::TestRequest::post()
                .uri("/api/channels/images/messages")
                .insert_header(("Authorization", format!("Bearer {token}")))
                .set_json(serde_json::json!({ "file_id": id }))
                .to_request(),
        )
        .await;
        let message_id = created["id"].as_str().unwrap();
        let message: Value = test::call_and_read_body_json(
            &app,
            test::TestRequest::get()
                .uri(&format!("/api/messages/{message_id}"))
                .insert_header(("Authorization", format!("Bearer {token}")))
                .to_request(),
        )
        .await;
        assert!(message["file_mime"].as_str().unwrap().starts_with("image/"));
        let url = message["preview_url"].as_str().unwrap();
        let preview = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(url)
                .insert_header(("Authorization", format!("Bearer {token}")))
                .to_request(),
        )
        .await;
        assert_eq!(preview.status(), StatusCode::OK);
        assert_eq!(
            preview.headers().get("cache-control").unwrap(),
            "private, no-cache"
        );
        let etag = preview.headers().get("etag").unwrap().clone();
        if filename == "bad.png" {
            assert_eq!(test::read_body(preview).await.as_ref(), source.as_slice());
        }
        let cached = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(url)
                .insert_header(("Authorization", format!("Bearer {token}")))
                .insert_header(("If-None-Match", etag.clone()))
                .to_request(),
        )
        .await;
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        sqlx::query("UPDATE channel_members SET can_read = 0 WHERE user_id = 'image-user'")
            .execute(&ctx.db.0)
            .await
            .unwrap();
        let denied = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(url)
                .insert_header(("Authorization", format!("Bearer {token}")))
                .insert_header(("If-None-Match", etag))
                .to_request(),
        )
        .await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        sqlx::query("UPDATE channel_members SET can_read = 1 WHERE user_id = 'image-user'")
            .execute(&ctx.db.0)
            .await
            .unwrap();
    }
}

#[actix_web::test]
async fn thumbnail_cache_uses_flat_typed_files_and_ignores_legacy_previews() {
    use stuffchat::thumbnail::{ensure_thumbnail, thumbnails_dir};

    let ctx = test_context().await;
    let dir = Path::new(&ctx.cfg.uploads_dir).join("thumbnails");
    assert_eq!(thumbnails_dir(&ctx.cfg), dir);
    std::fs::create_dir_all(dir.join("v2")).unwrap();
    // Neither the old AVIF cache nor the extensionless v2 cache is trusted.
    std::fs::write(dir.join("image.avif"), b"legacy preview").unwrap();
    std::fs::write(dir.join("v2/image"), b"legacy preview").unwrap();
    let source = ctx.root_dir.join("source.bmp");
    std::fs::write(&source, still(ImageFormat::Bmp)).unwrap();
    let (path, mime) = ensure_thumbnail(
        ctx.cfg.clone(),
        "image".into(),
        Some("image/bmp".into()),
        source.clone(),
    )
    .await
    .unwrap();
    assert_eq!(path, dir.join("image-preview.png"));
    assert_eq!(mime.as_deref(), Some("image/png"));
    assert_eq!(
        image::guess_format(&std::fs::read(&path).unwrap()).unwrap(),
        ImageFormat::Png
    );

    // Cached previews can be read without decoding the source again.
    std::fs::remove_file(&source).unwrap();
    let (cached, _) = ensure_thumbnail(
        ctx.cfg.clone(),
        "image".into(),
        Some("image/bmp".into()),
        source,
    )
    .await
    .unwrap();
    assert_eq!(cached, path);

    let source = ctx.root_dir.join("bad.png");
    std::fs::write(&source, b"invalid image").unwrap();
    for _ in 0..2 {
        let (path, mime) = ensure_thumbnail(
            ctx.cfg.clone(),
            "bad".into(),
            Some("image/png".into()),
            source.clone(),
        )
        .await
        .unwrap();
        assert_eq!(path, source);
        assert_eq!(mime.as_deref(), Some("image/png"));
    }
    assert!(dir.join("bad-preview.original").is_file());
    assert!(!dir.join("bad-preview.avif").exists());
    assert!(!dir.join("bad-preview.png").exists());
}

#[actix_web::test]
async fn failed_database_insert_cleans_original_and_preview() {
    let ctx = test_context().await;
    let source = still(ImageFormat::Png);
    let result = stuffchat::routes::files::save_file_bytes(
        &ctx.cfg,
        &ctx.db,
        "nonexistent-user",
        "image.png",
        "png",
        Some("image/png"),
        &source,
    )
    .await;
    assert!(result.is_err());
    assert!(
        std::fs::read_dir(&ctx.cfg.uploads_dir)
            .unwrap()
            .all(|entry| entry.unwrap().path().is_dir())
    );
    assert_eq!(
        std::fs::read_dir(stuffchat::thumbnail::thumbnails_dir(&ctx.cfg))
            .unwrap()
            .count(),
        0
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM files")
        .fetch_one(&ctx.db.0)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[actix_web::test]
async fn legacy_png_emojis_still_serve_and_duplicate_upload_leaves_no_file() {
    let ctx = test_context().await;
    let token = setup(&ctx).await;
    let dir = Path::new(&ctx.cfg.uploads_dir).join("emojis");
    std::fs::create_dir_all(&dir).unwrap();
    let source = still(ImageFormat::Png);
    std::fs::write(dir.join("legacy.png"), &source).unwrap();
    sqlx::query("INSERT INTO custom_emojis(id, name, created_by, created_at) VALUES ('legacy', 'legacy', 'image-user', ?)")
        .bind(chrono::Utc::now()).execute(&ctx.db.0).await.unwrap();
    let app = app!(ctx);
    let response = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/emojis/legacy/image")
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(test::read_body(response).await.as_ref(), source.as_slice());
    let duplicate = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/emojis")
            .insert_header(("Authorization", format!("Bearer {token}")))
            .insert_header(("Content-Type", "multipart/form-data; boundary=images"))
            .set_payload(multipart(Some("legacy"), "image.png", &source))
            .to_request(),
    )
    .await;
    assert_eq!(duplicate.status(), StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
}
