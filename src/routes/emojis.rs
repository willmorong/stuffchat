use crate::image_processing::{ImageOptions, atomic_write, process_image, run_image_job};
use crate::{
    auth::AuthUser, config::Config, db::Db, errors::ApiError, models::role::PERM_MANAGE_EMOJIS,
    permissions,
};
use actix_multipart::Multipart;
use actix_web::{HttpResponse, web};
use futures_util::TryStreamExt as _;
use sqlx::Row;

use std::path::Path;

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct Emoji {
    pub name: String,
    pub created_at: String,
    pub created_by: String,
}

pub async fn list_emojis(db: web::Data<Db>) -> Result<HttpResponse, ApiError> {
    let emojis = sqlx::query_as::<_, Emoji>(
        "SELECT name, created_at, created_by FROM custom_emojis WHERE deleted_at IS NULL",
    )
    .fetch_all(&db.0)
    .await?;
    Ok(HttpResponse::Ok().json(emojis))
}

pub async fn upload_emoji(
    cfg: web::Data<Config>,
    db: web::Data<Db>,
    user: AuthUser,
    mut payload: Multipart,
) -> Result<HttpResponse, ApiError> {
    permissions::require_permission(&db, &user.user_id, PERM_MANAGE_EMOJIS).await?;

    let mut name: Option<String> = None;
    let mut file_data: Option<Vec<u8>> = None;

    while let Some(mut field) = payload
        .try_next()
        .await
        .map_err(|_| ApiError::BadRequest("invalid multipart".into()))?
    {
        let field_name = field.name().unwrap_or("");

        if field_name == "name" {
            let mut buf = Vec::new();
            while let Some(chunk) = field.try_next().await.map_err(|_| ApiError::Internal)? {
                buf.extend_from_slice(&chunk);
                if buf.len() > 128 {
                    return Err(ApiError::BadRequest("emoji name too long".into()));
                }
            }
            name = Some(
                String::from_utf8(buf).map_err(|_| ApiError::BadRequest("invalid name".into()))?,
            );
        } else if field_name == "file" {
            let mut buf = Vec::new();
            while let Some(chunk) = field.try_next().await.map_err(|_| ApiError::Internal)? {
                buf.extend_from_slice(&chunk);
                if buf.len() > cfg.max_upload_size {
                    return Err(ApiError::BadRequest("file too large".into()));
                }
            }
            file_data = Some(buf);
        }
    }

    let name = name
        .ok_or(ApiError::BadRequest("missing name".into()))?
        .to_lowercase();
    let file_data = file_data.ok_or(ApiError::BadRequest("missing file".into()))?;

    // Validate name: lowercase letters, numbers, dashes, and underscores
    if !name
        .chars()
        .all(|c| c.is_lowercase() || c.is_numeric() || c == '-' || c == '_')
        || name.is_empty()
    {
        return Err(ApiError::BadRequest("invalid emoji name format".into()));
    }

    let id = uuid::Uuid::new_v4().to_string();
    let emoji_dir = Path::new(&cfg.uploads_dir).join("emojis");
    let id_job = id.clone();
    let (path, extension) = run_image_job(move || {
        let image = process_image(
            &file_data,
            "emoji",
            ImageOptions {
                size: 64,
                crop: false,
                quality: 75,
                choose_smaller: true,
            },
        )?;
        let path = emoji_dir.join(format!("{id_job}.{}", image.extension));
        atomic_write(&path, &image.bytes)?;
        Ok((path, image.extension))
    })
    .await?;

    let result = sqlx::query("INSERT INTO custom_emojis (id, name, created_by, created_at, image_extension) VALUES (?, ?, ?, ?, ?)")
        .bind(&id)
        .bind(&name)
        .bind(&user.user_id)
        .bind(chrono::Utc::now())
        .bind(extension)
        .execute(&db.0)
        .await
        .map_err(|e| {
            if let Some(err) = e.as_database_error()
                && err.is_unique_violation() {
                return ApiError::BadRequest("emoji name already exists".into());
            }
            ApiError::Internal
        });
    if let Err(err) = result {
        let _ = tokio::fs::remove_file(path).await;
        return Err(err);
    }

    Ok(HttpResponse::Ok().json(serde_json::json!({ "status": "ok", "name": name })))
}

pub async fn delete_emoji(
    db: web::Data<Db>,
    user: AuthUser,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    permissions::require_permission(&db, &user.user_id, PERM_MANAGE_EMOJIS).await?;

    let name = path.into_inner();

    let res = sqlx::query(
        "UPDATE custom_emojis SET deleted_at = ? WHERE name = ? AND deleted_at IS NULL",
    )
    .bind(chrono::Utc::now())
    .bind(&name)
    .execute(&db.0)
    .await?;

    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }

    Ok(HttpResponse::NoContent().finish())
}

pub async fn get_emoji_image(
    cfg: web::Data<Config>,
    db: web::Data<Db>,
    req: actix_web::HttpRequest,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let name = path.into_inner();

    let row = sqlx::query(
        "SELECT id, image_extension FROM custom_emojis WHERE name = ? AND deleted_at IS NULL",
    )
    .bind(&name)
    .fetch_optional(&db.0)
    .await?;

    let row = row.ok_or(ApiError::NotFound)?;
    let id: String = row.get("id");
    let extension: Option<String> = row.get("image_extension");
    let filename = format!("{id}.{}", extension.as_deref().unwrap_or("png"));
    let p = Path::new(&cfg.uploads_dir).join("emojis").join(&filename);

    let named = actix_files::NamedFile::open_async(p)
        .await
        .map_err(|_| ApiError::NotFound)?;
    let mut response = named.into_response(&req);
    // The name is mutable; ETag/Last-Modified revalidation keeps deletes correct.
    response.headers_mut().insert(
        actix_web::http::header::CACHE_CONTROL,
        actix_web::http::header::HeaderValue::from_static("public, no-cache"),
    );
    Ok(response)
}
