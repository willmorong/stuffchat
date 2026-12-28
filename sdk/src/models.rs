use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthResponse {
    pub access_token: String,
    pub refresh_token_id: String,
    pub refresh_token: String,
    pub user_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoleSummary {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Me {
    pub id: String,
    pub username: String,
    pub email: Option<String>,
    pub avatar_file_id: Option<String>,
    #[serde(default)]
    pub avatar_has_original: bool,
    #[serde(default)]
    pub is_bot: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub permissions: i64,
    #[serde(default)]
    pub roles: Vec<RoleSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct User {
    pub id: String,
    pub username: String,
    pub avatar_file_id: Option<String>,
    #[serde(default)]
    pub is_bot: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub is_voice: bool,
    pub is_private: bool,
    pub is_owner: bool,
    pub last_message_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChannelMember {
    pub user_id: String,
    pub can_read: bool,
    pub can_write: bool,
    pub can_manage: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reaction {
    pub emoji: String,
    pub users: Vec<String>,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<String>,
}

impl BotCommand {
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            usage: None,
        }
    }

    pub fn with_usage(mut self, usage: impl Into<String>) -> Self {
        self.usage = Some(usage.into());
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChannelCommand {
    pub name: String,
    pub description: String,
    pub usage: Option<String>,
    pub bot_user_id: String,
    pub bot_username: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RegisterCommandsResponse {
    pub commands: Vec<BotCommand>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub channel_id: String,
    pub user_id: String,
    pub content: Option<String>,
    pub file_url: Option<String>,
    pub filename: Option<String>,
    pub file_size: Option<i64>,
    pub file_mime: Option<String>,
    pub preview_url: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub edited_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub replying_to: Option<String>,
    #[serde(default)]
    pub reactions: Vec<Reaction>,
}

impl Message {
    /// If the message starts with a `/command`, returns `(command_name, trimmed_args)`.
    pub fn parse_command(&self) -> Option<(&str, &str)> {
        let trimmed = self.content.as_deref()?.trim();
        let rest = trimmed.strip_prefix('/')?;
        let (name, args) = match rest.find(char::is_whitespace) {
            Some(idx) => (&rest[..idx], rest[idx..].trim()),
            None => (rest, ""),
        };
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return None;
        }
        Some((name, args))
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct SendMessageRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_message_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replying_to: Option<String>,
}

impl SendMessageRequest {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            client_message_id: Some(Uuid::new_v4()),
            content: Some(content.into()),
            file_id: None,
            replying_to: None,
        }
    }

    pub fn file(file_id: impl Into<String>) -> Self {
        Self {
            client_message_id: Some(Uuid::new_v4()),
            content: None,
            file_id: Some(file_id.into()),
            replying_to: None,
        }
    }

    pub fn with_content(mut self, content: impl Into<String>) -> Self {
        self.content = Some(content.into());
        self
    }

    pub fn with_file(mut self, file_id: impl Into<String>) -> Self {
        self.file_id = Some(file_id.into());
        self
    }

    pub fn reply_to(mut self, message_id: impl Into<String>) -> Self {
        self.replying_to = Some(message_id.into());
        self
    }

    pub fn with_client_message_id(mut self, id: Uuid) -> Self {
        self.client_message_id = Some(id);
        self
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MessageIdResponse {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct UploadResponse {
    pub file_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ToggleReactionResponse {
    pub reactions: Vec<Reaction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub user_id: String,
    pub username: String,
    pub content_preview: String,
    pub has_attachment: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub replying_to: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResponse {
    pub results: Vec<SearchHit>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PresenceStatus {
    Online,
    Away,
    Dnd,
    Invisible,
    Offline,
}

impl PresenceStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            PresenceStatus::Online => "online",
            PresenceStatus::Away => "away",
            PresenceStatus::Dnd => "dnd",
            PresenceStatus::Invisible => "invisible",
            PresenceStatus::Offline => "offline",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPresence {
    pub user_id: String,
    pub status: String,
    pub last_heartbeat: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub enum Event {
    ConnectionMetadata {
        session_id: String,
        server_time: Option<DateTime<Utc>>,
    },
    MessageCreated(Message),
    MessageEdited {
        id: String,
        channel_id: String,
        content: String,
        edited_at: DateTime<Utc>,
    },
    MessageDeleted {
        id: String,
        channel_id: String,
        deleted_at: Option<DateTime<Utc>>,
    },
    ReactionUpdated {
        message_id: String,
        channel_id: String,
        reactions: Vec<Reaction>,
    },
    Typing {
        channel_id: String,
        user_id: String,
        started: bool,
    },
    UserUpdated {
        user_id: String,
    },
    BotCommandsUpdated {
        bot_user_id: String,
    },
    ReauthOk {
        expires_at: i64,
    },
    ReauthError {
        error: String,
    },
    Pong,
    Unknown(serde_json::Value),
}

impl Event {
    pub fn parse(raw: &str) -> crate::Result<Self> {
        let value: serde_json::Value = serde_json::from_str(raw)?;
        let Some(kind) = value.get("type").and_then(|v| v.as_str()) else {
            return Ok(Event::Unknown(value));
        };

        match kind {
            "connection_metadata" => {
                #[derive(Deserialize)]
                struct Payload {
                    session_id: String,
                    #[serde(default)]
                    server_time: Option<DateTime<Utc>>,
                }
                let p: Payload = serde_json::from_value(value)?;
                Ok(Event::ConnectionMetadata {
                    session_id: p.session_id,
                    server_time: p.server_time,
                })
            }
            "message_created" => {
                let msg: Message = serde_json::from_value(value)?;
                Ok(Event::MessageCreated(msg))
            }
            "message_edited" => {
                #[derive(Deserialize)]
                struct Payload {
                    id: String,
                    channel_id: String,
                    content: String,
                    edited_at: DateTime<Utc>,
                }
                let p: Payload = serde_json::from_value(value)?;
                Ok(Event::MessageEdited {
                    id: p.id,
                    channel_id: p.channel_id,
                    content: p.content,
                    edited_at: p.edited_at,
                })
            }
            "message_deleted" => {
                #[derive(Deserialize)]
                struct Payload {
                    id: String,
                    channel_id: String,
                    #[serde(default)]
                    deleted_at: Option<DateTime<Utc>>,
                }
                let p: Payload = serde_json::from_value(value)?;
                Ok(Event::MessageDeleted {
                    id: p.id,
                    channel_id: p.channel_id,
                    deleted_at: p.deleted_at,
                })
            }
            "reaction_updated" => {
                #[derive(Deserialize)]
                struct Payload {
                    message_id: String,
                    channel_id: String,
                    reactions: Vec<Reaction>,
                }
                let p: Payload = serde_json::from_value(value)?;
                Ok(Event::ReactionUpdated {
                    message_id: p.message_id,
                    channel_id: p.channel_id,
                    reactions: p.reactions,
                })
            }
            "typing" => {
                #[derive(Deserialize)]
                struct Payload {
                    channel_id: String,
                    user_id: String,
                    started: bool,
                }
                let p: Payload = serde_json::from_value(value)?;
                Ok(Event::Typing {
                    channel_id: p.channel_id,
                    user_id: p.user_id,
                    started: p.started,
                })
            }
            "user_updated" => {
                #[derive(Deserialize)]
                struct Payload {
                    user_id: String,
                }
                let p: Payload = serde_json::from_value(value)?;
                Ok(Event::UserUpdated { user_id: p.user_id })
            }
            "bot_commands_updated" => {
                #[derive(Deserialize)]
                struct Payload {
                    bot_user_id: String,
                }
                let p: Payload = serde_json::from_value(value)?;
                Ok(Event::BotCommandsUpdated {
                    bot_user_id: p.bot_user_id,
                })
            }
            "reauth_ok" => {
                #[derive(Deserialize)]
                struct Payload {
                    expires_at: i64,
                }
                let p: Payload = serde_json::from_value(value)?;
                Ok(Event::ReauthOk {
                    expires_at: p.expires_at,
                })
            }
            "reauth_error" => {
                #[derive(Deserialize)]
                struct Payload {
                    error: String,
                }
                let p: Payload = serde_json::from_value(value)?;
                Ok(Event::ReauthError { error: p.error })
            }
            "pong" => Ok(Event::Pong),
            _ => Ok(Event::Unknown(value)),
        }
    }
}
