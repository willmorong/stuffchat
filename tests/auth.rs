mod common;

use actix_web::{App, http::StatusCode, test, web};
use common::test_context;
use serde_json::{Value, json};
use stuffchat::auth;

#[actix_web::test]
async fn registration_reports_short_password() {
    let ctx = test_context().await;
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(ctx.cfg.clone()))
            .app_data(web::Data::new(ctx.db.clone()))
            .app_data(web::Data::new(ctx.chat_server.clone()))
            .app_data(web::Data::new(None::<stuffchat::push::PushRelayRuntime>))
            .configure(|cfg| stuffchat::app::configure(cfg, true)),
    )
    .await;

    let request = test::TestRequest::post()
        .uri("/api/auth/register")
        .set_json(json!({
            "username": "new-user",
            "email": "new-user@example.com",
            "password": "short"
        }))
        .to_request();
    let response = test::call_service(&app, request).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = test::read_body_json(response).await;
    assert_eq!(
        body["error"],
        "bad request: password must be at least 8 characters"
    );
}

#[actix_web::test]
async fn refresh_rotation_is_single_use_and_keeps_one_active_session() {
    let ctx = test_context().await;
    common::insert_user(&ctx.db, "rotation-user", "rotation-user").await;
    let (token_id, token) = auth::create_refresh_token(&ctx.db, "rotation-user")
        .await
        .expect("create refresh token");

    let first = auth::verify_and_rotate_refresh_token(&ctx.db, &token_id, &token);
    let second = auth::verify_and_rotate_refresh_token(&ctx.db, &token_id, &token);
    let (first, second) = tokio::join!(first, second);

    assert_ne!(
        first.is_ok(),
        second.is_ok(),
        "a refresh token must rotate only once"
    );
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM refresh_tokens WHERE user_id = ? AND revoked_at IS NULL",
    )
    .bind("rotation-user")
    .fetch_one(&ctx.db.0)
    .await
    .expect("count active tokens");
    assert_eq!(active, 1);
}

#[actix_web::test]
async fn revoking_user_sessions_invalidates_session_access_tokens() {
    let ctx = test_context().await;
    common::insert_user(&ctx.db, "revoke-user", "revoke-user").await;
    let (token_id, _) = auth::create_refresh_token(&ctx.db, "revoke-user")
        .await
        .expect("create refresh token");
    let token = auth::create_access_token_for_session("revoke-user", Some(&token_id), &ctx.cfg)
        .expect("create access token");
    let claims = auth::verify_access_token(&token, &ctx.cfg).expect("verify access token");
    assert_eq!(claims.sid.as_deref(), Some(token_id.as_str()));
    assert!(
        auth::is_session_active(&ctx.db, "revoke-user", &token_id)
            .await
            .unwrap()
    );

    auth::revoke_user_sessions(&ctx.db, "revoke-user")
        .await
        .unwrap();
    assert!(
        !auth::is_session_active(&ctx.db, "revoke-user", &token_id)
            .await
            .unwrap()
    );
}
