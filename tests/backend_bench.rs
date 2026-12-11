//! Run with cargo test --release --test backend_bench -- --ignored --nocapture
mod common;

use actix_web::web;
use std::time::Instant;
use stuffchat::{auth::AuthUser, permissions, routes::messages, thumbnail};

#[actix_web::test]
#[ignore = "manual performance measurement"]
async fn post_and_encode() {
    let ctx = common::test_context().await;
    common::insert_user(&ctx.db, "bench", "bench").await;
    common::insert_channel(&ctx.db, "room", "room", "bench", false).await;
    permissions::seed_default_roles(&ctx.db).await.unwrap();
    let db = web::Data::new(ctx.db.clone());
    let chat = web::Data::new(ctx.chat_server.clone());
    let push = web::Data::new(None);
    let start = Instant::now();
    for i in 0..1000 {
        let response = messages::post_message(
            db.clone(),
            chat.clone(),
            push.clone(),
            AuthUser {
                user_id: "bench".into(),
                session_id: None,
            },
            web::Path::from("room".to_owned()),
            web::Json(
                serde_json::from_value(serde_json::json!({
                    "content":format!("Hello {i}"), "client_message_id":uuid::Uuid::new_v4()
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert!(response.status().is_success());
    }
    println!("1000 sequential posts: {:?}", start.elapsed());
    let image = image::RgbImage::from_fn(1280, 720, |x, y| {
        image::Rgb([x as u8, y as u8, (x ^ y) as u8])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let start = Instant::now();
    for _ in 0..5 {
        std::hint::black_box(thumbnail::create_thumbnail_bytes(bytes.get_ref()).unwrap());
    }
    println!("5 PNG to AVIF thumbnails: {:?}", start.elapsed());
    ctx.db.0.close().await;
    std::fs::remove_dir_all(ctx.root_dir).unwrap();
}
