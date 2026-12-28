use crate::{
    auth,
    auth::AuthUser,
    config::Config,
    db::Db,
    errors::ApiError,
    ws::server::{BroadcastAll, ChatServer},
};
use actix_multipart::Multipart;
use actix_web::{HttpResponse, web};
use futures_util::TryStreamExt as _;
use serde::{Deserialize, Serialize};
use sqlx::Row;

pub(crate) async fn save_avatar_from_multipart(
    cfg: &Config,
    db: &Db,
    user_id: &str,
    mut payload: Multipart,
) -> Result<crate::routes::files::SavedFile, ApiError> {
    use crate::avatar::{AVATAR_MIME_TYPE, AVATAR_ORIGINAL_NAME, process_avatar_upload};
    use crate::image_processing::{atomic_write, run_image_job};
    use crate::routes::files::{SavedFile, read_multipart_file};

    let field = payload
        .try_next()
        .await
        .map_err(|_| ApiError::BadRequest("invalid multipart".into()))?
        .ok_or_else(|| ApiError::BadRequest("no file".into()))?;
    let uploaded = read_multipart_file(cfg, field).await?;
    if payload
        .try_next()
        .await
        .map_err(|_| ApiError::BadRequest("invalid multipart".into()))?
        .is_some()
    {
        return Err(ApiError::BadRequest("too many files".into()));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let source_id = uuid::Uuid::new_v4().to_string();
    let stored = format!("{id}.avif");
    let source_stored = format!("{source_id}.original");
    let path = std::path::Path::new(&cfg.uploads_dir).join(&stored);
    let source_path = std::path::Path::new(&cfg.uploads_dir).join(&source_stored);
    let path_job = path.clone();
    let source_path_job = source_path.clone();
    let source_name = uploaded.original_name.clone();
    let source_size = uploaded.data.len() as i64;
    let source_mime = infer::get(&uploaded.data).map(|kind| kind.mime_type().to_owned());
    let size = run_image_job(move || {
        let processed = process_avatar_upload(&uploaded.data, &uploaded.original_name)?;
        atomic_write(&source_path_job, &uploaded.data)?;
        if let Err(err) = atomic_write(&path_job, &processed.bytes) {
            let _ = std::fs::remove_file(source_path_job);
            return Err(err);
        }
        Ok(processed.bytes.len() as i64)
    })
    .await?;

    let result: Result<(), sqlx::Error> = async {
        let mut tx = db.0.begin().await?;
        let now = chrono::Utc::now();
        sqlx::query("INSERT INTO files(id, user_id, original_name, stored_name, mime_type, size_bytes, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)")
            .bind(&source_id).bind(user_id).bind(&source_name).bind(&source_stored).bind(source_mime).bind(source_size).bind(now)
            .execute(&mut *tx).await?;
        sqlx::query("INSERT INTO files(id, user_id, original_name, stored_name, mime_type, size_bytes, created_at, original_file_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .bind(&id).bind(user_id).bind(AVATAR_ORIGINAL_NAME).bind(&stored).bind(AVATAR_MIME_TYPE).bind(size).bind(now).bind(&source_id)
            .execute(&mut *tx).await?;
        sqlx::query("INSERT INTO profile_pictures(user_id, file_id, set_at) VALUES (?, ?, ?) ON CONFLICT(user_id) DO UPDATE SET file_id = excluded.file_id, set_at = excluded.set_at")
            .bind(user_id).bind(&id).bind(now).execute(&mut *tx).await?;
        sqlx::query("UPDATE users SET avatar_file_id = ?, updated_at = ? WHERE id = ?")
            .bind(&id).bind(now).bind(user_id).execute(&mut *tx).await?;
        tx.commit().await
    }.await;
    if let Err(err) = result {
        let _ = tokio::fs::remove_file(path).await;
        let _ = tokio::fs::remove_file(source_path).await;
        return Err(err.into());
    }
    Ok(SavedFile { file_id: id })
}

pub async fn me(
    db: web::Data<Db>,
    user: super::super::auth::AuthUser,
) -> Result<HttpResponse, ApiError> {
    let row = sqlx::query("SELECT u.id, u.username, u.email, u.avatar_file_id, u.is_bot, u.created_at, u.updated_at, f.original_file_id FROM users u LEFT JOIN files f ON f.id = u.avatar_file_id WHERE u.id = ?")
        .bind(&user.user_id)
        .fetch_optional(&db.0).await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let permissions: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(r.permissions), 0)
         FROM user_roles ur
         INNER JOIN roles r ON r.id = ur.role_id
         WHERE ur.user_id = ?",
    )
    .bind(&user.user_id)
    .fetch_one(&db.0)
    .await?;
    let role_rows = sqlx::query("SELECT r.id, r.name FROM roles r INNER JOIN user_roles ur ON ur.role_id = r.id WHERE ur.user_id = ? ORDER BY r.name ASC")
        .bind(&user.user_id)
        .fetch_all(&db.0).await?;
    let roles: Vec<serde_json::Value> = role_rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "id": r.get::<String,_>("id"),
                "name": r.get::<String,_>("name"),
            })
        })
        .collect();
    let user = serde_json::json!({
        "id": row.get::<String,_>("id"),
        "username": row.get::<String,_>("username"),
        "email": row.get::<Option<String>,_>("email"),
        "avatar_file_id": row.get::<Option<String>,_>("avatar_file_id"),
        "avatar_has_original": row.get::<Option<String>,_>("original_file_id").is_some(),
        "is_bot": row.get::<i64,_>("is_bot") != 0,
        "created_at": row.get::<chrono::DateTime<chrono::Utc>,_>("created_at"),
        "updated_at": row.get::<chrono::DateTime<chrono::Utc>,_>("updated_at"),
        "permissions": permissions,
        "roles": roles,
    });
    Ok(HttpResponse::Ok().json(user))
}

#[derive(Deserialize)]
pub struct UpdateMeReq {
    pub username: Option<String>,
    pub email: Option<String>,
}

pub async fn update_me(
    db: web::Data<Db>,
    chat: web::Data<actix::Addr<ChatServer>>,
    user: AuthUser,
    body: web::Json<UpdateMeReq>,
) -> Result<HttpResponse, ApiError> {
    if body.username.as_deref().map_or(false, |u| u.len() < 3) {
        return Err(ApiError::BadRequest("username too short".into()));
    }
    sqlx::query("UPDATE users SET username = COALESCE(?, username), email = COALESCE(?, email), updated_at = ? WHERE id = ?")
        .bind(&body.username)
        .bind(&body.email)
        .bind(chrono::Utc::now())
        .bind(&user.user_id)
        .execute(&db.0).await?;

    // Broadcast profile update
    chat.do_send(BroadcastAll {
        payload: serde_json::json!({
            "type": "user_updated",
            "user_id": user.user_id,
        })
        .to_string(),
    });

    me(db, user).await
}

#[derive(Deserialize)]
pub struct ChangePasswordReq {
    pub current_password: String,
    pub new_password: String,
}

pub async fn change_password(
    db: web::Data<Db>,
    user: AuthUser,
    body: web::Json<ChangePasswordReq>,
) -> Result<HttpResponse, ApiError> {
    if body.new_password.len() < 8 {
        return Err(ApiError::BadRequest("new password too short".into()));
    }
    let row = sqlx::query("SELECT password_hash FROM users WHERE id = ?")
        .bind(&user.user_id)
        .fetch_one(&db.0)
        .await?;
    let hash: String = row.get("password_hash");
    if !auth::verify_password(&hash, &body.current_password).await? {
        return Err(ApiError::Forbidden);
    }
    let new_hash = auth::hash_password(&body.new_password).await?;
    let mut tx = db.0.begin().await?;
    sqlx::query("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?")
        .bind(new_hash)
        .bind(chrono::Utc::now())
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE refresh_tokens SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL",
    )
    .bind(chrono::Utc::now())
    .bind(&user.user_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(HttpResponse::Ok().finish())
}

pub async fn upload_avatar(
    cfg: web::Data<Config>,
    db: web::Data<Db>,
    chat: web::Data<actix::Addr<ChatServer>>,
    user: AuthUser,
    payload: Multipart,
) -> Result<HttpResponse, ApiError> {
    let saved = save_avatar_from_multipart(&cfg, &db, &user.user_id, payload).await?;
    // Broadcast profile update
    chat.do_send(BroadcastAll {
        payload: serde_json::json!({
            "type": "user_updated",
            "user_id": user.user_id,
        })
        .to_string(),
    });

    Ok(HttpResponse::Ok().json(serde_json::json!({"avatar_file_id": saved.file_id})))
}

#[derive(Serialize)]
pub struct UserPublic {
    id: String,
    username: String,
    avatar_file_id: Option<String>,
    is_bot: bool,
}

// List all users (basic public info). Requires authentication.
pub async fn list_users(db: web::Data<Db>, _user: AuthUser) -> Result<HttpResponse, ApiError> {
    let rows =
        sqlx::query("SELECT id, username, avatar_file_id, is_bot FROM users ORDER BY username ASC")
            .fetch_all(&db.0)
            .await?;
    let users: Vec<UserPublic> = rows
        .into_iter()
        .map(|r| UserPublic {
            id: r.get("id"),
            username: r.get("username"),
            avatar_file_id: r.get("avatar_file_id"),
            is_bot: r.get::<i64, _>("is_bot") != 0,
        })
        .collect();
    Ok(HttpResponse::Ok().json(users))
}

// Any authenticated user can get public info about another user.
pub async fn get_user(
    db: web::Data<Db>,
    _user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let user_id = path.into_inner();
    let row = sqlx::query("SELECT id, username, avatar_file_id, is_bot FROM users WHERE id = ?")
        .bind(&user_id)
        .fetch_optional(&db.0)
        .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let user = UserPublic {
        id: row.get("id"),
        username: row.get("username"),
        avatar_file_id: row.get("avatar_file_id"),
        is_bot: row.get::<i64, _>("is_bot") != 0,
    };
    Ok(HttpResponse::Ok().json(user))
}

// Any authenticated user can get another user's avatar.
// This redirects to the actual file serving endpoint.
pub async fn get_user_avatar(
    db: web::Data<Db>,
    _user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let user_id = path.into_inner();
    // This query joins users and files to get the file_id and original_name for the redirect URL.
    let row = sqlx::query(
        "SELECT f.id, f.original_name FROM files f INNER JOIN users u ON u.avatar_file_id = f.id WHERE u.id = ?")
        .bind(&user_id)
        .fetch_optional(&db.0).await?;

    let row = row.ok_or(ApiError::NotFound)?;
    let file_id: String = row.get("id");
    let original_name: String = row.get("original_name");

    // URL-encode the filename to handle special characters.
    // Note: You'll need to add the `urlencoding` crate to your Cargo.toml.
    let file_url = format!("/files/{}/{}", file_id, urlencoding::encode(&original_name));

    Ok(HttpResponse::Found()
        .append_header((actix_web::http::header::LOCATION, file_url))
        .finish())
}
