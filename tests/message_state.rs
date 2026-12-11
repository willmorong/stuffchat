mod common;

use actix_web::web;
use stuffchat::{
    auth::AuthUser,
    errors::ApiError,
    routes::{channels, reactions},
};

fn user() -> AuthUser {
    AuthUser {
        user_id: "alice".into(),
        session_id: None,
    }
}

async fn fixture() -> common::TestContext {
    let ctx = common::test_context().await;
    common::insert_user(&ctx.db, "alice", "alice").await;
    common::insert_channel(&ctx.db, "one", "one", "alice", false).await;
    common::insert_channel(&ctx.db, "two", "two", "alice", false).await;
    for (id, channel, second) in [
        ("a", "one", 1),
        ("b", "one", 2),
        ("c", "one", 2),
        ("d", "two", 3),
    ] {
        sqlx::query(
            "INSERT INTO messages(id,channel_id,user_id,created_at) VALUES (?,?,'alice',?)",
        )
        .bind(id)
        .bind(channel)
        .bind(chrono::DateTime::from_timestamp(second, 0).unwrap())
        .execute(&ctx.db.0)
        .await
        .unwrap();
    }
    ctx
}

#[actix_web::test]
async fn read_position_is_monotonic_and_channel_scoped() {
    let ctx = fixture().await;
    let mark = |id: &str| {
        channels::mark_read(
            web::Data::new(ctx.db.clone()),
            user(),
            web::Path::from("one".to_owned()),
            web::Json(channels::MarkReadReq {
                message_id: id.to_owned(),
            }),
        )
    };
    for id in ["b", "c", "b", "a"] {
        assert!(mark(id).await.unwrap().status().is_success());
    }
    for id in ["d", "missing"] {
        assert!(matches!(mark(id).await, Err(ApiError::NotFound)));
    }
    let latest: String = sqlx::query_scalar("SELECT last_read_message_id FROM channel_unread")
        .fetch_one(&ctx.db.0)
        .await
        .unwrap();
    assert_eq!(latest, "c");
}

#[actix_web::test]
async fn simultaneous_reaction_toggles_cancel_out() {
    let ctx = fixture().await;
    let toggle = || {
        reactions::toggle_reaction(
            web::Data::new(ctx.db.clone()),
            web::Data::new(ctx.chat_server.clone()),
            user(),
            web::Path::from(("a".into(), "👍".into())),
        )
    };
    let (a, b) = tokio::join!(toggle(), toggle());
    assert!(a.unwrap().status().is_success());
    assert!(b.unwrap().status().is_success());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM message_reactions")
        .fetch_one(&ctx.db.0)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[actix_web::test]
async fn post_and_push_commit_together_and_retries_return_one_id() {
    use stuffchat::{permissions, push::PushRelayRuntime, routes::messages};
    let mut ctx = fixture().await;
    common::insert_user(&ctx.db, "bob", "bob").await;
    permissions::seed_default_roles(&ctx.db).await.unwrap();
    sqlx::query("INSERT INTO channel_members(channel_id,user_id,can_read,can_write,can_manage) VALUES ('one','bob',1,1,0)")
        .execute(&ctx.db.0).await.unwrap();
    ctx.cfg.push_relay_url = Some("http://127.0.0.1:9".into());
    ctx.cfg.push_relay_server_id = Some("test".into());
    ctx.cfg.push_relay_server_secret = Some("test".into());
    let push = web::Data::new(Some(
        PushRelayRuntime::new(&ctx.cfg, ctx.db.clone()).unwrap(),
    ));
    let client_id = uuid::Uuid::new_v4();
    let post = |text: &str| {
        messages::post_message(
            web::Data::new(ctx.db.clone()),
            web::Data::new(ctx.chat_server.clone()),
            push.clone(),
            user(),
            web::Path::from("one".to_owned()),
            web::Json(messages::PostMessageReq {
                content: Some(text.into()),
                client_message_id: Some(client_id),
                file_id: None,
                replying_to: None,
            }),
        )
    };
    sqlx::query("CREATE TRIGGER reject_push BEFORE INSERT ON push_events BEGIN SELECT RAISE(ABORT,'queue unavailable'); END")
        .execute(&ctx.db.0).await.unwrap();
    assert!(matches!(post("hello").await, Err(ApiError::Internal)));
    let count = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM messages WHERE client_message_id IS NOT NULL",
        )
        .fetch_one(&ctx.db.0)
    };
    assert_eq!(count().await.unwrap(), 0);
    sqlx::query("DROP TRIGGER reject_push")
        .execute(&ctx.db.0)
        .await
        .unwrap();
    let (a, b) = tokio::join!(post("hello"), post("hello"));
    let first = actix_web::body::to_bytes(a.unwrap().into_body())
        .await
        .unwrap();
    let second = actix_web::body::to_bytes(b.unwrap().into_body())
        .await
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(count().await.unwrap(), 1);
    let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM push_events")
        .fetch_one(&ctx.db.0)
        .await
        .unwrap();
    assert_eq!(events, 1);
    assert!(matches!(post("changed").await, Err(ApiError::Conflict(_))));
}
