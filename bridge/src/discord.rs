use async_trait::async_trait;
use serenity::builder::{CreateAllowedMentions, CreateMessage};
use serenity::http::Http;
use serenity::model::gateway::Ready;
use serenity::model::id::ChannelId;
use serenity::prelude::{Context, EventHandler};
use std::sync::Arc;

/// Outgoing message sent from Stuffchat to Discord.
///
/// Kept as a dedicated struct so future two-way chat support (e.g. embeds,
/// reply references, or per-channel routing) can extend it without changing
/// the `DiscordClient` trait signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingMessage {
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscordError {
    Upstream(String),
}

impl std::fmt::Display for DiscordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Upstream(msg) => write!(f, "discord error: {msg}"),
        }
    }
}

impl std::error::Error for DiscordError {}

/// Abstraction over Discord message delivery for easy testing and future
/// multi-channel / two-way chat extensions.
#[async_trait]
pub trait DiscordClient: Send + Sync {
    async fn send_message(&self, message: &OutgoingMessage) -> Result<(), DiscordError>;
}

pub type SharedDiscordClient = Arc<dyn DiscordClient>;

/// Serenity Gateway event handler that keeps the bot connected and Online in
/// Discord. To add two-way chat later, enable `GUILD_MESSAGES | MESSAGE_CONTENT`
/// intents in `main.rs` and implement `EventHandler::message` here.
pub struct BridgeEventHandler;

#[async_trait]
impl EventHandler for BridgeEventHandler {
    async fn ready(&self, _ctx: Context, ready: Ready) {
        log::info!("Connected to Discord as {}", ready.user.name);
    }
}

pub struct SerenityDiscordClient {
    http: Arc<Http>,
    channel_id: ChannelId,
}

impl SerenityDiscordClient {
    pub fn new(http: Arc<Http>, channel_id: ChannelId) -> Self {
        Self { http, channel_id }
    }

    fn build_message(message: &OutgoingMessage) -> CreateMessage {
        CreateMessage::new()
            .content(&message.content)
            .allowed_mentions(CreateAllowedMentions::new())
    }
}

#[async_trait]
impl DiscordClient for SerenityDiscordClient {
    async fn send_message(&self, message: &OutgoingMessage) -> Result<(), DiscordError> {
        let payload = Self::build_message(message);
        self.channel_id
            .send_message(&self.http, payload)
            .await
            .map(|_| ())
            .map_err(|err| DiscordError::Upstream(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_payload_disables_all_mentions() {
        let message = OutgoingMessage {
            content: "@everyone joined".to_string(),
        };
        let payload = SerenityDiscordClient::build_message(&message);
        let json = serde_json::to_value(&payload).expect("serialize message");
        assert_eq!(json["content"], "@everyone joined");
        assert_eq!(json["allowed_mentions"]["parse"], serde_json::json!([]));
    }
}
