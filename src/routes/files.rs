use crate::permissions;
use crate::{
    auth::AuthUser, config::Config, db::Db, errors::ApiError, models::role::PERM_UPLOAD_FILES,
};
use actix_multipart::Multipart;
use actix_web::http::header::{ContentDisposition, DispositionParam, DispositionType};
use actix_web::{HttpRequest, HttpResponse, web};
use futures_util::TryStreamExt as _;
use sanitize_filename::sanitize;
use sqlx::Row;
use std::io::Write;
use std::path::Path;

#[derive(serde::Serialize)]
pub struct UploadResp {
    pub file_id: String,
}

pub async fn upload_file(
    cfg: web::Data<Config>,
    db: web::Data<Db>,
    user: AuthUser,
    mut payload: Multipart,
) -> Result<HttpResponse, ApiError> {
    permissions::require_permission(&db, &user.user_id, PERM_UPLOAD_FILES).await?;

    let Some(item) = payload
        .try_next()
        .await
        .map_err(|_| ApiError::BadRequest("invalid multipart".into()))?
    else {
        return Err(ApiError::BadRequest("no file part".into()));
    };
    let saved = save_multipart_file(&cfg, &db, &user.user_id, item).await?;
    Ok(HttpResponse::Ok().json(UploadResp {
        file_id: saved.file_id,
    }))
}

pub struct SavedFile {
    pub file_id: String,
}

pub struct UploadedFile {
    pub original_name: String,
    pub data: Vec<u8>,
}

pub async fn read_multipart_file(
    cfg: &Config,
    mut field: actix_multipart::Field,
) -> Result<UploadedFile, ApiError> {
    let content_disposition = field.content_disposition().cloned();
    let original = content_disposition
        .and_then(|cd| cd.get_filename().map(|s| s.to_string()))
        .unwrap_or_else(|| "upload.bin".into());
    let original_safe = sanitize(&original);
    let mut data: Vec<u8> = Vec::new();
    while let Some(chunk) = field
        .try_next()
        .await
        .map_err(|_| ApiError::BadRequest("upload read error".into()))?
    {
        data.extend_from_slice(&chunk);
        if data.len() > cfg.max_upload_size {
            return Err(ApiError::BadRequest("file too large".into()));
        }
    }

    Ok(UploadedFile {
        original_name: original_safe,
        data,
    })
}

pub async fn save_multipart_file(
    cfg: &Config,
    db: &Db,
    user_id: &str,
    field: actix_multipart::Field,
) -> Result<SavedFile, ApiError> {
    let uploaded = read_multipart_file(cfg, field).await?;
    let data = uploaded.data;
    let mime = infer::get(&data).map(|t| t.mime_type().to_string());
    let ext = Path::new(&uploaded.original_name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("bin");
    save_file_bytes(
        cfg,
        db,
        user_id,
        &uploaded.original_name,
        ext,
        mime.as_deref(),
        &data,
    )
    .await
}

pub async fn save_file_bytes(
    cfg: &Config,
    db: &Db,
    user_id: &str,
    original_name: &str,
    extension: &str,
    mime_type: Option<&str>,
    data: &[u8],
) -> Result<SavedFile, ApiError> {
    let id = uuid::Uuid::new_v4().to_string();
    let stored_name = format!("{}.{}", id, extension.trim_start_matches('.'));
    let path = std::path::Path::new(&cfg.uploads_dir).join(&stored_name);
    let mut f = std::fs::File::create(&path).map_err(|_| ApiError::Internal)?;
    f.write_all(data).map_err(|_| ApiError::Internal)?;
    crate::thumbnail::create_thumbnail_file(cfg, &id, mime_type, data)?;

    sqlx::query("INSERT INTO files(id, user_id, original_name, stored_name, mime_type, size_bytes, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)")
        .bind(&id)
        .bind(user_id)
        .bind(original_name)
        .bind(&stored_name)
        .bind(mime_type)
        .bind(data.len() as i64)
        .bind(chrono::Utc::now())
        .execute(&db.0)
        .await?;

    Ok(SavedFile { file_id: id })
}

// Updated to accept a filename segment for the URL, but only use the ID for lookup.
// Route pattern should be something like: .route("/files/{id}/{filename:.*}", web::get().to(get_file))
pub async fn get_file(
    cfg: web::Data<Config>,
    db: web::Data<Db>,
    req: HttpRequest,
    path: web::Path<(String, String)>, // (id, filename) - filename is ignored for lookup
) -> Result<HttpResponse, ApiError> {
    let (id, _filename) = path.into_inner();

    let row = sqlx::query("SELECT stored_name, original_name, mime_type FROM files WHERE id = ?")
        .bind(&id)
        .fetch_optional(&db.0)
        .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let stored: String = row.get("stored_name");
    let original: String = row.get("original_name"); // already sanitized at upload
    let mime: Option<String> = row.get("mime_type");

    let p = std::path::Path::new(&cfg.uploads_dir).join(&stored);
    if !p.exists() {
        return Err(ApiError::NotFound);
    }

    let named = actix_files::NamedFile::open_async(p)
        .await
        .map_err(|_| ApiError::Internal)?
        .use_last_modified(true)
        .prefer_utf8(true)
        .set_content_disposition(ContentDisposition {
            disposition: DispositionType::Inline,
            parameters: vec![DispositionParam::Filename(original.clone())],
        });

    let mut resp = named.into_response(&req);
    if let Some(m) = mime
        && let Ok(val) = actix_web::http::header::HeaderValue::from_str(&m)
    {
        resp.headers_mut()
            .insert(actix_web::http::header::CONTENT_TYPE, val);
    }
    Ok(resp)
}
