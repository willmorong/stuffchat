use crate::{
    auth::AuthUser,
    db::Db,
    errors::ApiError,
    ws::server::{BroadcastAll, ChatServer},
};
use actix_web::{HttpResponse, web};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::collections::HashSet;

const MAX_COMMANDS_PER_BOT: usize = 50;
const MAX_COMMAND_NAME_LEN: usize = 32;
const MAX_DESCRIPTION_LEN: usize = 200;
const MAX_USAGE_LEN: usize = 100;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BotCommandInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub usage: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SetBotCommandsReq {
    pub commands: Vec<BotCommandInput>,
}

#[derive(Debug, Serialize)]
pub struct RegisteredBotCommand {
    pub name: String,
    pub description: String,
    pub usage: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ChannelBotCommand {
    pub name: String,
    pub description: String,
    pub usage: Option<String>,
    pub bot_user_id: String,
    pub bot_username: String,
}

fn normalize_command_name(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().trim_start_matches('/').to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > MAX_COMMAND_NAME_LEN {
        return Err(ApiError::BadRequest(
            "command name must be 1-32 characters".into(),
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(ApiError::BadRequest(
            "command name may only contain lowercase letters, numbers, '-' and '_'".into(),
        ));
    }
    Ok(trimmed)
}

/// Declaratively replace the authenticated bot's registered slash commands.
pub async fn set_my_commands(
    db: web::Data<Db>,
    chat: web::Data<actix::Addr<ChatServer>>,
    user: AuthUser,
    body: web::Json<SetBotCommandsReq>,
) -> Result<HttpResponse, ApiError> {
    let is_bot: Option<i64> = sqlx::query_scalar("SELECT is_bot FROM users WHERE id = ?")
        .bind(&user.user_id)
        .fetch_optional(&db.0)
        .await?;
    if is_bot.unwrap_or(0) == 0 {
        return Err(ApiError::Forbidden);
    }

    if body.commands.len() > MAX_COMMANDS_PER_BOT {
        return Err(ApiError::BadRequest(format!(
            "at most {MAX_COMMANDS_PER_BOT} commands per bot"
        )));
    }

    let mut seen = HashSet::new();
    let mut normalized = Vec::with_capacity(body.commands.len());
    for cmd in &body.commands {
        let name = normalize_command_name(&cmd.name)?;
        if !seen.insert(name.clone()) {
            return Err(ApiError::BadRequest(format!(
                "duplicate command name: {name}"
            )));
        }
        let description = cmd.description.trim().to_string();
        if description.chars().count() > MAX_DESCRIPTION_LEN {
            return Err(ApiError::BadRequest(format!(
                "command description exceeds {MAX_DESCRIPTION_LEN} characters"
            )));
        }
        let usage = cmd
            .usage
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if usage
            .as_deref()
            .is_some_and(|u| u.chars().count() > MAX_USAGE_LEN)
        {
            return Err(ApiError::BadRequest(format!(
                "command usage exceeds {MAX_USAGE_LEN} characters"
            )));
        }
        normalized.push(RegisteredBotCommand {
            name,
            description,
            usage,
        });
    }

    let now = Utc::now();
    let mut tx = db.0.begin().await?;
    sqlx::query("DELETE FROM bot_commands WHERE bot_user_id = ?")
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await?;

    for cmd in &normalized {
        sqlx::query(
            "INSERT INTO bot_commands(bot_user_id, name, description, usage, updated_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&user.user_id)
        .bind(&cmd.name)
        .bind(&cmd.description)
        .bind(&cmd.usage)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    chat.do_send(BroadcastAll {
        payload: serde_json::json!({
            "type": "bot_commands_updated",
            "bot_user_id": user.user_id,
        })
        .to_string(),
    });

    Ok(HttpResponse::Ok().json(serde_json::json!({ "commands": normalized })))
}

/// List all registered bot commands (across bots).
pub async fn list_bot_commands(
    db: web::Data<Db>,
    _user: AuthUser,
) -> Result<HttpResponse, ApiError> {
    let rows = sqlx::query(
        "SELECT bc.name, bc.description, bc.usage, bc.bot_user_id, u.username AS bot_username
         FROM bot_commands bc
         INNER JOIN users u ON u.id = bc.bot_user_id
         WHERE u.is_bot = 1
         ORDER BY bc.name ASC, u.username ASC",
    )
    .fetch_all(&db.0)
    .await?;

    let commands: Vec<ChannelBotCommand> = rows
        .into_iter()
        .map(|r| ChannelBotCommand {
            name: r.get("name"),
            description: r.get("description"),
            usage: r.get("usage"),
            bot_user_id: r.get("bot_user_id"),
            bot_username: r.get("bot_username"),
        })
        .collect();

    Ok(HttpResponse::Ok().json(commands))
}

/// List registered commands for bots that are members of a specific channel.
pub async fn list_channel_commands(
    db: web::Data<Db>,
    user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let channel_id = path.into_inner();
    let membership = sqlx::query(
        "SELECT can_read FROM channel_members cm
         INNER JOIN channels c ON c.id = cm.channel_id
         WHERE cm.channel_id = ? AND cm.user_id = ? AND c.deleted_at IS NULL",
    )
    .bind(&channel_id)
    .bind(&user.user_id)
    .fetch_optional(&db.0)
    .await?;
    let membership = membership.ok_or(ApiError::Forbidden)?;
    if membership.get::<i64, _>("can_read") == 0 {
        return Err(ApiError::Forbidden);
    }

    let rows = sqlx::query(
        "SELECT bc.name, bc.description, bc.usage, bc.bot_user_id, u.username AS bot_username
         FROM bot_commands bc
         INNER JOIN users u ON u.id = bc.bot_user_id
         INNER JOIN channel_members cm ON cm.user_id = bc.bot_user_id AND cm.channel_id = ?
         WHERE u.is_bot = 1 AND cm.can_read = 1
         ORDER BY bc.name ASC, u.username ASC",
    )
    .bind(&channel_id)
    .fetch_all(&db.0)
    .await?;

    let commands: Vec<ChannelBotCommand> = rows
        .into_iter()
        .map(|r| ChannelBotCommand {
            name: r.get("name"),
            description: r.get("description"),
            usage: r.get("usage"),
            bot_user_id: r.get("bot_user_id"),
            bot_username: r.get("bot_username"),
        })
        .collect();

    Ok(HttpResponse::Ok().json(commands))
}
