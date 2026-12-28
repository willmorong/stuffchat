mod common;

use actix_web::{App, http::StatusCode, test, web};
use common::{auth_token, grant_role, insert_channel, insert_role, insert_user, test_context};
use serde_json::{Value, json};
use stuffchat::permissions;

#[actix_web::test]
async fn admin_can_create_bot_and_bot_flag_appears_on_user_endpoints() {
    let mut ctx = test_context().await;
    ctx.cfg.invite_only = true;
    permissions::seed_default_roles(&ctx.db)
        .await
        .expect("seed roles");

    insert_user(&ctx.db, "admin-1", "admin").await;
    insert_user(&ctx.db, "user-1", "alice").await;
    insert_role(&ctx.db, "role-admin", "admin").await;
    grant_role(&ctx.db, "admin-1", "role-admin").await;
    insert_channel(&ctx.db, "chan-public", "general", "admin-1", false).await;

    let admin_token = auth_token(&ctx.cfg, "admin-1");
    let user_token = auth_token(&ctx.cfg, "user-1");
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(ctx.cfg.clone()))
            .app_data(web::Data::new(ctx.db.clone()))
            .app_data(web::Data::new(ctx.chat_server.clone()))
            .app_data(web::Data::new(None::<stuffchat::push::PushRelayRuntime>))
            .configure(|cfg| stuffchat::app::configure(cfg, true)),
    )
    .await;

    // Non-admin cannot create bot
    let forbidden_req = test::TestRequest::post()
        .uri("/api/admin/bots")
        .insert_header(("Authorization", format!("Bearer {user_token}")))
        .set_json(json!({
            "username": "helper-bot",
            "password": "password123"
        }))
        .to_request();
    let forbidden_resp = test::call_service(&app, forbidden_req).await;
    assert_eq!(forbidden_resp.status(), StatusCode::FORBIDDEN);

    // Admin creates bot (bypasses invite_only)
    let create_req = test::TestRequest::post()
        .uri("/api/admin/bots")
        .insert_header(("Authorization", format!("Bearer {admin_token}")))
        .set_json(json!({
            "username": "helper-bot",
            "password": "password123"
        }))
        .to_request();
    let create_resp = test::call_service(&app, create_req).await;
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created: Value = test::read_body_json(create_resp).await;
    let bot_id = created["id"].as_str().expect("bot id").to_string();
    assert_eq!(created["username"], "helper-bot");
    assert_eq!(created["is_bot"], true);

    // Bot can log in normally and post a message in the public channel
    let login_req = test::TestRequest::post()
        .uri("/api/auth/login")
        .set_json(json!({
            "username_or_email": "helper-bot",
            "password": "password123"
        }))
        .to_request();
    let login_resp = test::call_service(&app, login_req).await;
    assert_eq!(login_resp.status(), StatusCode::OK);
    let auth_body: Value = test::read_body_json(login_resp).await;
    let bot_token = auth_body["access_token"].as_str().expect("bot token");

    let post_req = test::TestRequest::post()
        .uri("/api/channels/chan-public/messages")
        .insert_header(("Authorization", format!("Bearer {bot_token}")))
        .set_json(json!({ "content": "**Hello** from bot!" }))
        .to_request();
    let post_resp = test::call_service(&app, post_req).await;
    assert_eq!(post_resp.status(), StatusCode::OK);

    // /api/users/me reports is_bot: true for the bot
    let me_req = test::TestRequest::get()
        .uri("/api/users/me")
        .insert_header(("Authorization", format!("Bearer {bot_token}")))
        .to_request();
    let me_resp = test::call_service(&app, me_req).await;
    assert_eq!(me_resp.status(), StatusCode::OK);
    let me_body: Value = test::read_body_json(me_resp).await;
    assert_eq!(me_body["is_bot"], true);

    // /api/users/{id} reports is_bot accurately
    let get_bot_req = test::TestRequest::get()
        .uri(&format!("/api/users/{bot_id}"))
        .insert_header(("Authorization", format!("Bearer {user_token}")))
        .to_request();
    let get_bot_resp = test::call_service(&app, get_bot_req).await;
    assert_eq!(get_bot_resp.status(), StatusCode::OK);
    let bot_pub: Value = test::read_body_json(get_bot_resp).await;
    assert_eq!(bot_pub["is_bot"], true);

    let get_alice_req = test::TestRequest::get()
        .uri("/api/users/user-1")
        .insert_header(("Authorization", format!("Bearer {user_token}")))
        .to_request();
    let get_alice_resp = test::call_service(&app, get_alice_req).await;
    let alice_pub: Value = test::read_body_json(get_alice_resp).await;
    assert_eq!(alice_pub["is_bot"], false);

    // /api/users list includes is_bot
    let list_req = test::TestRequest::get()
        .uri("/api/users")
        .insert_header(("Authorization", format!("Bearer {user_token}")))
        .to_request();
    let list_resp = test::call_service(&app, list_req).await;
    let users: Vec<Value> = test::read_body_json(list_resp).await;
    let listed_bot = users.iter().find(|u| u["id"] == bot_id).expect("bot in list");
    assert_eq!(listed_bot["is_bot"], true);
}

#[actix_web::test]
async fn admin_can_toggle_is_bot_via_patch_and_logs_change() {
    let ctx = test_context().await;
    insert_user(&ctx.db, "admin-1", "admin").await;
    insert_user(&ctx.db, "user-2", "bob").await;
    insert_role(&ctx.db, "role-admin", "admin").await;
    grant_role(&ctx.db, "admin-1", "role-admin").await;

    let admin_token = auth_token(&ctx.cfg, "admin-1");
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(ctx.cfg.clone()))
            .app_data(web::Data::new(ctx.db.clone()))
            .app_data(web::Data::new(ctx.chat_server.clone()))
            .app_data(web::Data::new(None::<stuffchat::push::PushRelayRuntime>))
            .configure(|cfg| stuffchat::app::configure(cfg, true)),
    )
    .await;

    // Toggle bob -> bot
    let patch_req = test::TestRequest::patch()
        .uri("/api/admin/users/user-2")
        .insert_header(("Authorization", format!("Bearer {admin_token}")))
        .set_json(json!({ "is_bot": true }))
        .to_request();
    let patch_resp = test::call_service(&app, patch_req).await;
    assert_eq!(patch_resp.status(), StatusCode::OK);

    // Verify in /api/admin/users
    let admin_users_req = test::TestRequest::get()
        .uri("/api/admin/users")
        .insert_header(("Authorization", format!("Bearer {admin_token}")))
        .to_request();
    let admin_users_resp = test::call_service(&app, admin_users_req).await;
    let admin_users: Vec<Value> = test::read_body_json(admin_users_resp).await;
    let bob = admin_users
        .iter()
        .find(|u| u["id"] == "user-2")
        .expect("bob in admin list");
    assert_eq!(bob["is_bot"], true);

    // Verify admin log only records is_bot change (not null email)
    let logs_req = test::TestRequest::get()
        .uri("/api/admin/logs?limit=10")
        .insert_header(("Authorization", format!("Bearer {admin_token}")))
        .to_request();
    let logs_resp = test::call_service(&app, logs_req).await;
    let logs: Vec<Value> = test::read_body_json(logs_resp).await;
    let updated_log = logs
        .iter()
        .find(|entry| entry["action_type"] == "user.updated")
        .expect("user.updated log");
    assert_eq!(updated_log["action_info"]["changes"], json!({ "is_bot": true }));
}
