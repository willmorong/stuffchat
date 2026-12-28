//! Async Rust client and bot SDK for Stuffchat.
//!
//! # Quick start
//! ```no_run
//! use async_trait::async_trait;
//! use stuffchat_bot::{Bot, Client, Context, EventHandler, Message};
//!
//! struct PingBot;
//!
//! #[async_trait]
//! impl EventHandler for PingBot {
//!     async fn on_message(&self, ctx: &Context, msg: Message) {
//!         if msg.content.as_deref() == Some("!ping") {
//!             let _ = ctx.reply(&msg, "**Pong!** `latency: 0ms`").await;
//!         }
//!     }
//! }
//!
//! #[tokio::main]
//! async fn main() -> stuffchat_bot::Result<()> {
//!     let client = Client::login("http://localhost:8080", "pingbot", "secret-password").await?;
//!     Bot::new(client).run(PingBot).await
//! }
//! ```

mod auth;
mod client;
mod error;
mod models;
mod ws;

pub use async_trait::async_trait;
pub use client::Client;
pub use error::{Error, Result};
pub use models::{
    AuthResponse, BotCommand, Channel, ChannelCommand, ChannelMember, Event, Me, Message,
    PresenceStatus, Reaction, RoleSummary, SearchHit, SearchResponse, SendMessageRequest, User,
    UserPresence,
};
pub use ws::{Bot, BotConfig, Context, EventHandler, WsConnection};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::decode_jwt_exp;
    use crate::client::normalize_base_url;
    use crate::ws::build_ws_url;
    use base64::Engine as _;

    #[test]
    fn normalizes_http_and_ws_urls() {
        let base = normalize_base_url("https://chat.example.com").expect("base url");
        assert_eq!(base.as_str(), "https://chat.example.com/");

        let ws = build_ws_url(&base, "tok123").expect("ws url");
        assert_eq!(ws.as_str(), "wss://chat.example.com/ws?token=tok123");

        let local = normalize_base_url("http://127.0.0.1:8080/").expect("local");
        let local_ws = build_ws_url(&local, "abc").expect("local ws");
        assert_eq!(local_ws.as_str(), "ws://127.0.0.1:8080/ws?token=abc");
    }

    #[test]
    fn decodes_jwt_expiration() {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256"}"#);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(r#"{"sub":"u1","exp":1893456000}"#);
        let token = format!("{header}.{payload}.sig");
        assert_eq!(decode_jwt_exp(&token), Some(1_893_456_000));
    }

    #[test]
    fn parses_known_and_unknown_ws_events() {
        let created = Event::parse(
            r#"{
                "type": "message_created",
                "id": "m1",
                "channel_id": "c1",
                "user_id": "u1",
                "content": "hello **world**",
                "file_url": null,
                "filename": null,
                "file_size": null,
                "file_mime": null,
                "preview_url": null,
                "created_at": "2026-01-01T00:00:00Z",
                "replying_to": null
            }"#,
        )
        .expect("parse message_created");
        match created {
            Event::MessageCreated(msg) => {
                assert_eq!(msg.id, "m1");
                assert_eq!(msg.content.as_deref(), Some("hello **world**"));
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let unknown = Event::parse(r#"{"type":"future_event","foo":42}"#).expect("parse unknown");
        assert!(matches!(unknown, Event::Unknown(_)));

        let cmds_updated = Event::parse(r#"{"type":"bot_commands_updated","bot_user_id":"bot-1"}"#)
            .expect("parse bot_commands_updated");
        assert!(matches!(
            cmds_updated,
            Event::BotCommandsUpdated { bot_user_id } if bot_user_id == "bot-1"
        ));
    }

    #[test]
    fn parses_slash_commands_from_messages() {
        let make = |content: Option<&str>| Message {
            id: "m1".into(),
            channel_id: "c1".into(),
            user_id: "u1".into(),
            content: content.map(str::to_owned),
            file_url: None,
            filename: None,
            file_size: None,
            file_mime: None,
            preview_url: None,
            created_at: chrono::Utc::now(),
            edited_at: None,
            replying_to: None,
            reactions: vec![],
        };

        assert_eq!(make(Some("/help")).parse_command(), Some(("help", "")));
        assert_eq!(
            make(Some("/model claude-sonnet-4")).parse_command(),
            Some(("model", "claude-sonnet-4"))
        );
        assert_eq!(make(Some("  /new  ")).parse_command(), Some(("new", "")));
        assert_eq!(make(Some("hello world")).parse_command(), None);
        assert_eq!(make(Some("/")).parse_command(), None);
    }
}
