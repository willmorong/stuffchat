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
