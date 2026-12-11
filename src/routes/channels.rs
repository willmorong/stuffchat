use crate::{
    admin_log,
    auth::AuthUser,
    db::Db,
    errors::ApiError,
    models::role::PERM_CREATE_CHANNELS,
    permissions,
    ws::server::{ChatServer, RecheckVoicePermissions},
};
use actix_web::{HttpResponse, web};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;

#[derive(Serialize)]
struct ChannelResp {
    id: String,
    name: String,
    is_voice: bool,
    is_private: bool,
    is_owner: bool,
    last_message_at: Option<chrono::DateTime<Utc>>,
}

pub async fn list_channels(db: web::Data<Db>, user: AuthUser) -> Result<HttpResponse, ApiError> {
    let rows = sqlx::query(
        "SELECT c.id, c.name, c.is_voice, c.is_private, c.created_by,
        (SELECT created_at FROM messages WHERE channel_id = c.id AND deleted_at IS NULL ORDER BY created_at DESC LIMIT 1) as last_message_at
        FROM channels c
        INNER JOIN channel_members m ON m.channel_id = c.id
        WHERE m.user_id = ? AND c.deleted_at IS NULL",
    )
    .bind(&user.user_id)
    .fetch_all(&db.0)
    .await?;
    let list: Vec<ChannelResp> = rows
        .into_iter()
        .map(|r| ChannelResp {
            id: r.get("id"),
            name: r.get::<String, _>("name"),
            is_voice: r.get::<i64, _>("is_voice") != 0,
            is_private: r.get::<i64, _>("is_private") != 0,
            is_owner: r.get::<String, _>("created_by") == user.user_id,
            last_message_at: r.get("last_message_at"),
        })
        .collect();
    Ok(HttpResponse::Ok().json(list))
}

#[derive(Serialize)]
struct UnreadState {
    channel_id: String,
    last_read_message_id: Option<String>,
    last_read_at: Option<chrono::DateTime<Utc>>,
}

pub async fn get_unread(db: web::Data<Db>, user: AuthUser) -> Result<HttpResponse, ApiError> {
    let rows = sqlx::query(
        "SELECT channel_id, last_read_message_id, last_read_at FROM channel_unread WHERE user_id = ?"
    )
    .bind(&user.user_id)
    .fetch_all(&db.0)
    .await?;

    let list: Vec<UnreadState> = rows
        .into_iter()
        .map(|r| UnreadState {
            channel_id: r.get("channel_id"),
            last_read_message_id: r.get("last_read_message_id"),
            last_read_at: r.get("last_read_at"),
        })
        .collect();

    Ok(HttpResponse::Ok().json(list))
}

#[derive(Deserialize)]
pub struct MarkReadReq {
    pub message_id: String,
}

pub async fn mark_read(
    db: web::Data<Db>,
    user: AuthUser,
    path: web::Path<String>,
    body: web::Json<MarkReadReq>,
) -> Result<HttpResponse, ApiError> {
    let channel_id = path.into_inner();
    let now = Utc::now();

    let mut tx = db.0.begin_with("BEGIN IMMEDIATE").await?;
    let row = sqlx::query(
        "SELECT m.created_at FROM channel_members cm
         JOIN channels c ON c.id = cm.channel_id AND c.deleted_at IS NULL
         LEFT JOIN messages m ON m.channel_id = cm.channel_id AND m.id = ? AND m.deleted_at IS NULL
         WHERE cm.channel_id = ? AND cm.user_id = ? AND cm.can_read = 1",
    )
    .bind(&body.message_id)
    .bind(&channel_id)
    .bind(&user.user_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::Forbidden)?;
    let created_at = row
        .get::<Option<String>, _>("created_at")
        .ok_or(ApiError::NotFound)?;

    // Use the same (created_at, id) order as message pagination.
    sqlx::query(
        "INSERT INTO channel_unread (channel_id, user_id, last_read_message_id, last_read_at, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(channel_id, user_id) DO UPDATE SET
            last_read_message_id = excluded.last_read_message_id,
            last_read_at = excluded.last_read_at, updated_at = excluded.updated_at
         WHERE last_read_at IS NULL OR (excluded.last_read_at, excluded.last_read_message_id)
             > (last_read_at, COALESCE(last_read_message_id, ''))"
    )
    .bind(&channel_id).bind(&user.user_id).bind(&body.message_id).bind(created_at).bind(now)
    .execute(&mut *tx).await?;
    tx.commit().await?;

    Ok(HttpResponse::Ok().finish())
}

#[derive(Deserialize)]
pub struct MarkNotifiedReq {
    pub message_id: String,
}

pub async fn mark_notified(
    db: web::Data<Db>,
    user: AuthUser,
    path: web::Path<String>,
    body: web::Json<MarkNotifiedReq>,
) -> Result<HttpResponse, ApiError> {
    let channel_id = path.into_inner();
    let now = Utc::now();

    // Verify user is a member of this channel
    let membership =
        sqlx::query("SELECT can_read FROM channel_members WHERE channel_id = ? AND user_id = ?")
            .bind(&channel_id)
            .bind(&user.user_id)
            .fetch_optional(&db.0)
            .await?;
    if membership.is_none() {
        return Err(ApiError::Forbidden);
    }

    sqlx::query(
        "INSERT INTO channel_unread (channel_id, user_id, last_notified_message_id, updated_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT(channel_id, user_id) DO UPDATE SET last_notified_message_id = ?, updated_at = ?"
    )
    .bind(&channel_id).bind(&user.user_id).bind(&body.message_id).bind(now)
    .bind(&body.message_id).bind(now)
    .execute(&db.0).await?;

    Ok(HttpResponse::Ok().finish())
}

pub async fn check_ownership(
    db: web::Data<Db>,
    user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let channel_id = path.into_inner();
    let row = sqlx::query("SELECT created_by FROM channels WHERE id = ? AND deleted_at IS NULL")
        .bind(&channel_id)
        .fetch_optional(&db.0)
        .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let created_by: String = row.get("created_by");
    Ok(HttpResponse::Ok().json(serde_json::json!({ "is_owner": created_by == user.user_id })))
}

#[derive(Deserialize)]
pub struct EditChannelReq {
    pub name: Option<String>,
    pub is_voice: Option<bool>,
    pub is_private: Option<bool>,
}

pub async fn edit_channel(
    db: web::Data<Db>,
    user: AuthUser,
    path: web::Path<String>,
    body: web::Json<EditChannelReq>,
) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();

    // verify manage permission
    let row = sqlx::query(
        "SELECT name, is_voice, is_private, created_by FROM channels WHERE id = ? AND deleted_at IS NULL",
    )
        .bind(&id)
        .fetch_optional(&db.0)
        .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let current_name: String = row.get("name");
    let current_is_voice = row.get::<i64, _>("is_voice") != 0;
    let current_is_private = row.get::<i64, _>("is_private") != 0;
    if !permissions::can_manage_channel(&db, &user.user_id, &id).await? {
        return Err(ApiError::Forbidden);
    }

    let next_name = match body.name.as_ref() {
        Some(name) => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(ApiError::BadRequest("name cannot be empty".into()));
            }
            trimmed.to_string()
        }
        None => current_name.clone(),
    };
    let next_is_voice = body.is_voice.unwrap_or(current_is_voice);
    let next_is_private = body.is_private.unwrap_or(current_is_private);

    let mut changes = serde_json::Map::new();
    if next_name != current_name {
        changes.insert("name".into(), json!(next_name));
    }
    if next_is_voice != current_is_voice {
        changes.insert("is_voice".into(), json!(next_is_voice));
    }
    if next_is_private != current_is_private {
        changes.insert("is_private".into(), json!(next_is_private));
    }

    if changes.is_empty() {
        return Ok(HttpResponse::Ok().finish());
    }

    sqlx::query("UPDATE channels SET name = ?, is_voice = ?, is_private = ? WHERE id = ?")
        .bind(&next_name)
        .bind(next_is_voice)
        .bind(next_is_private)
        .bind(&id)
        .execute(&db.0)
        .await?;

    admin_log::record_admin_log(
        &db.0,
        &user.user_id,
        "channel.updated",
        &json!({
            "channel_id": &id,
            "changes": changes,
        }),
    )
    .await?;

    Ok(HttpResponse::Ok().finish())
}

#[derive(Deserialize)]
pub struct CreateChannelReq {
    pub name: String,
    pub is_voice: Option<bool>,
    pub is_private: Option<bool>,
    // Optional list of user IDs to add as initial members (used for private channels)
    pub members: Option<Vec<String>>,
}

pub async fn create_channel(
    db: web::Data<Db>,
    user: AuthUser,
    body: web::Json<CreateChannelReq>,
) -> Result<HttpResponse, ApiError> {
    permissions::require_permission(&db, &user.user_id, PERM_CREATE_CHANNELS).await?;
    if body.name.trim().is_empty() {
        return Err(ApiError::BadRequest("name required".into()));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = Utc::now();
    let is_private = body.is_private.unwrap_or(false);

    let mut tx = db.0.begin().await?;

    sqlx::query("INSERT INTO channels(id,name,is_voice,is_private,created_by,created_at) VALUES (?,?,?,?,?,?)")
        .bind(&id)
        .bind(&body.name)
        .bind(body.is_voice.unwrap_or(false))
        .bind(is_private)
        .bind(&user.user_id)
        .bind(now)
        .execute(&mut *tx).await?;

    if is_private {
        // For private channels, add the creator as a manager.
        sqlx::query("INSERT INTO channel_members(channel_id, user_id, can_read, can_write, can_manage) VALUES (?, ?, 1, 1, 1)")
            .bind(&id)
            .bind(&user.user_id)
            .execute(&mut *tx).await?;

        // Add any specified members (non-managers by default). Ignore the creator if included.
        if let Some(members) = &body.members {
            for uid in members {
                if uid == &user.user_id {
                    continue;
                }
                sqlx::query("INSERT OR IGNORE INTO channel_members(channel_id, user_id, can_read, can_write, can_manage) VALUES (?, ?, 1, 1, 0)")
                    .bind(&id)
                    .bind(uid)
                    .execute(&mut *tx).await?;
            }
        }
    } else {
        // For public channels, add all non-creator users as members.
        sqlx::query("INSERT INTO channel_members(channel_id, user_id, can_read, can_write, can_manage) SELECT ?, id, 1, 1, 0 FROM users WHERE id != ?")
            .bind(&id)
            .bind(&user.user_id)
            .execute(&mut *tx).await?;
        // And add the creator as a manager.
        sqlx::query("INSERT INTO channel_members(channel_id, user_id, can_read, can_write, can_manage) VALUES (?, ?, 1, 1, 1)")
            .bind(&id)
            .bind(&user.user_id)
            .execute(&mut *tx).await?;
    }

    let action_info = if is_private {
        json!({
            "channel_id": &id,
            "channel_name": body.name,
            "is_voice": body.is_voice.unwrap_or(false),
            "is_private": true,
            "initial_member_ids": body.members.clone().unwrap_or_default(),
        })
    } else {
        json!({
            "channel_id": &id,
            "channel_name": body.name,
            "is_voice": body.is_voice.unwrap_or(false),
            "is_private": false,
            "membership_mode": "all_public_users",
        })
    };
    admin_log::record_admin_log(&mut *tx, &user.user_id, "channel.created", &action_info).await?;

    tx.commit().await?;

    Ok(HttpResponse::Ok().json(serde_json::json!({"id": id})))
}

pub async fn delete_channel(
    db: web::Data<Db>,
    chat: web::Data<actix::Addr<ChatServer>>,
    user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();
    // verify management permissions
    let row = sqlx::query("SELECT name FROM channels WHERE id = ? AND deleted_at IS NULL")
        .bind(&id)
        .fetch_optional(&db.0)
        .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let channel_name: String = row.get("name");
    if !permissions::can_manage_channel(&db, &user.user_id, &id).await? {
        return Err(ApiError::Forbidden);
    }

    sqlx::query("UPDATE channels SET deleted_at = ? WHERE id = ?")
        .bind(chrono::Utc::now())
        .bind(&id)
        .execute(&db.0)
        .await?;
    chat.do_send(RecheckVoicePermissions {
        user_id: None,
        channel_id: Some(id.clone()),
    });
    admin_log::record_admin_log(
        &db.0,
        &user.user_id,
        "channel.deleted",
        &json!({
            "channel_id": &id,
            "channel_name": channel_name,
        }),
    )
    .await?;
    Ok(HttpResponse::Ok().finish())
}

pub async fn join_channel(
    db: web::Data<Db>,
    user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();
    // For private channels you’d enforce an invite; for now, allow if not private
    let row = sqlx::query("SELECT is_private FROM channels WHERE id = ? AND deleted_at IS NULL")
        .bind(&id)
        .fetch_optional(&db.0)
        .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let is_private: i64 = row.get("is_private");
    if is_private != 0 {
        return Err(ApiError::Forbidden);
    }
    sqlx::query("INSERT OR IGNORE INTO channel_members(channel_id, user_id, can_read, can_write, can_manage) VALUES (?, ?, 1, 1, 0)")
        .bind(&id)
        .bind(&user.user_id)
        .execute(&db.0).await?;
    Ok(HttpResponse::Ok().finish())
}

pub async fn leave_channel(
    db: web::Data<Db>,
    chat: web::Data<actix::Addr<ChatServer>>,
    user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();
    let row = sqlx::query("SELECT created_by FROM channels WHERE id = ? AND deleted_at IS NULL")
        .bind(&id)
        .fetch_optional(&db.0)
        .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let created_by: String = row.get("created_by");
    if created_by == user.user_id {
        return Err(ApiError::Forbidden);
    }

    sqlx::query("DELETE FROM channel_members WHERE channel_id = ? AND user_id = ?")
        .bind(&id)
        .bind(&user.user_id)
        .execute(&db.0)
        .await?;
    chat.do_send(RecheckVoicePermissions {
        user_id: Some(user.user_id.clone()),
        channel_id: Some(id),
    });
    Ok(HttpResponse::Ok().finish())
}

pub async fn list_members(
    db: web::Data<Db>,
    user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();
    // require read membership
    let r = sqlx::query(
        "SELECT 1 FROM channel_members WHERE channel_id = ? AND user_id = ? AND can_read = 1",
    )
    .bind(&id)
    .bind(&user.user_id)
    .fetch_optional(&db.0)
    .await?;
    if r.is_none() {
        return Err(ApiError::Forbidden);
    }

    let rows = sqlx::query(
        "SELECT user_id, can_read, can_write, can_manage FROM channel_members WHERE channel_id = ?",
    )
    .bind(&id)
    .fetch_all(&db.0)
    .await?;
    let members: Vec<_> = rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "user_id": r.get::<String,_>("user_id"),
                "can_read": r.get::<i64,_>("can_read") != 0,
                "can_write": r.get::<i64,_>("can_write") != 0,
                "can_manage": r.get::<i64,_>("can_manage") != 0,
            })
        })
        .collect();
    Ok(HttpResponse::Ok().json(members))
}

#[derive(Serialize)]
pub struct ChannelInfoResp {
    pub name: String,
    pub owner_username: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub message_count: i64,
}

pub async fn get_channel_info(
    db: web::Data<Db>,
    user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();

    // Verify membership
    let membership = sqlx::query(
        "SELECT 1 FROM channel_members WHERE channel_id = ? AND user_id = ? AND can_read = 1",
    )
    .bind(&id)
    .bind(&user.user_id)
    .fetch_optional(&db.0)
    .await?;

    if membership.is_none() {
        return Err(ApiError::Forbidden);
    }

    // Fetch channel info and owner username
    let channel_row = sqlx::query(
        "SELECT c.name, c.created_at, u.username as owner_username
         FROM channels c
         JOIN users u ON c.created_by = u.id
         WHERE c.id = ? AND c.deleted_at IS NULL",
    )
    .bind(&id)
    .fetch_optional(&db.0)
    .await?;

    let channel_row = channel_row.ok_or(ApiError::NotFound)?;

    // Fetch message count
    let count_row = sqlx::query(
        "SELECT COUNT(*) as count FROM messages WHERE channel_id = ? AND deleted_at IS NULL",
    )
    .bind(&id)
    .fetch_one(&db.0)
    .await?;

    Ok(HttpResponse::Ok().json(ChannelInfoResp {
        name: channel_row.get("name"),
        owner_username: channel_row.get("owner_username"),
        created_at: channel_row.get("created_at"),
        message_count: count_row.get("count"),
    }))
}

// Admin/manager: add or remove users
#[derive(Deserialize)]
pub struct ModifyMembersReq {
    pub add: Option<Vec<String>>,
    pub remove: Option<Vec<String>>,
}

pub async fn modify_members(
    db: web::Data<Db>,
    chat: web::Data<actix::Addr<ChatServer>>,
    user: AuthUser,
    path: web::Path<String>,
    body: web::Json<ModifyMembersReq>,
) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();
    let row = sqlx::query("SELECT created_by FROM channels WHERE id = ? AND deleted_at IS NULL")
        .bind(&id)
        .fetch_optional(&db.0)
        .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let created_by: String = row.get("created_by");
    if !permissions::can_manage_channel(&db, &user.user_id, &id).await? {
        return Err(ApiError::Forbidden);
    }

    let add = body.add.clone().unwrap_or_default();
    let remove = body.remove.clone().unwrap_or_default();

    if let Some(add) = &body.add {
        for uid in add {
            sqlx::query("INSERT OR IGNORE INTO channel_members(channel_id, user_id, can_read, can_write, can_manage) VALUES (?, ?, 1, 1, 0)")
                .bind(&id).bind(uid).execute(&db.0).await?;
        }
    }
    if let Some(remove) = &body.remove {
        for uid in remove {
            if uid == &created_by {
                return Err(ApiError::Forbidden);
            }
            sqlx::query("DELETE FROM channel_members WHERE channel_id = ? AND user_id = ?")
                .bind(&id)
                .bind(uid)
                .execute(&db.0)
                .await?;
            chat.do_send(RecheckVoicePermissions {
                user_id: Some(uid.clone()),
                channel_id: Some(id.clone()),
            });
        }
    }

    if !add.is_empty() || !remove.is_empty() {
        admin_log::record_admin_log(
            &db.0,
            &user.user_id,
            "channel.members_modified",
            &json!({
                "channel_id": &id,
                "added_user_ids": add,
                "removed_user_ids": remove,
            }),
        )
        .await?;
    }

    Ok(HttpResponse::Ok().finish())
}
