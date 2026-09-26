use crate::image_processing::{atomic_write, run_image_job};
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
    let cfg_job = cfg.clone();
    let id_job = id.clone();
    let mime_job = mime_type.map(str::to_owned);
    let data_job = data.to_vec();
    let path_job = path.clone();
    run_image_job(move || {
        atomic_write(&path_job, &data_job)?;
        if let Err(err) = crate::thumbnail::create_thumbnail_file(
            &cfg_job,
            &id_job,
            mime_job.as_deref(),
            &data_job,
        ) {
            log::warn!("could not cache attachment preview: {err}");
        }
        Ok(())
    })
    .await?;

    let result = sqlx::query("INSERT INTO files(id, user_id, original_name, stored_name, mime_type, size_bytes, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)")
        .bind(&id)
        .bind(user_id)
        .bind(original_name)
        .bind(&stored_name)
        .bind(mime_type)
        .bind(data.len() as i64)
        .bind(chrono::Utc::now())
        .execute(&db.0)
        .await;
    if let Err(err) = result {
        let _ = tokio::fs::remove_file(&path).await;
        for extension in crate::thumbnail::THUMBNAIL_CACHE_EXTENSIONS {
            let _ = tokio::fs::remove_file(crate::thumbnail::thumbnail_path(cfg, &id, extension)).await;
        }
        return Err(err.into());
    }

    Ok(SavedFile { file_id: id })
}

#[derive(serde::Deserialize)]
pub struct FileQuery {
    #[serde(default)]
    pub original: bool,
    pub size: Option<u32>,
}
pub async fn get_file(
    cfg: web::Data<Config>,
    db: web::Data<Db>,
    req: HttpRequest,
    query: web::Query<FileQuery>,
    path: web::Path<(String, String)>, // (id, filename) - filename is ignored for lookup
) -> Result<HttpResponse, ApiError> {
    let (mut id, _filename) = path.into_inner();
    if query.original {
        let source: Option<String> =
            sqlx::query_scalar("SELECT original_file_id FROM files WHERE id = ?")
                .bind(&id)
                .fetch_optional(&db.0)
                .await?
                .flatten();
        if let Some(source) = source {
            id = source;
        }
    }

    let row = sqlx::query("SELECT f.stored_name, f.original_name, f.mime_type, o.stored_name AS source_stored_name FROM files f LEFT JOIN files o ON o.id = f.original_file_id WHERE f.id = ?")
        .bind(&id)
        .fetch_optional(&db.0)
        .await?;
    let row = row.ok_or(ApiError::NotFound)?;
    let stored: String = row.get("stored_name");
    let original: String = row.get("original_name"); // already sanitized at upload
    let mime: Option<String> = row.get("mime_type");

    let mut p = std::path::Path::new(&cfg.uploads_dir).join(&stored);
    let mut mime = mime;
    let mut immutable = true;
    if !query.original
        && let Some(size) = query.size
    {
        if ![64, 128, 256].contains(&size) {
            return Err(ApiError::BadRequest("unsupported avatar size".into()));
        }
        // Only avatars have variants; arbitrary attachments stay untouched.
        let is_avatar: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM profile_pictures WHERE file_id = ?) OR EXISTS(SELECT 1 FROM files WHERE id = ? AND original_file_id IS NOT NULL)")
            .bind(&id).bind(&id).fetch_one(&db.0).await?;
        if is_avatar {
            let _lock =
                crate::image_processing::derivative_lock(&format!("avatar-{id}-{size}")).await;
            let source = row
                .get::<Option<String>, _>("source_stored_name")
                .map(|stored| Path::new(&cfg.uploads_dir).join(stored))
                .unwrap_or_else(|| p.clone());
            let variant = Path::new(&cfg.uploads_dir)
                .join("avatars")
                .join(format!("{id}-{size}.avif"));
            let result = run_image_job(move || {
                if !variant.exists() {
                    let bytes = std::fs::read(source).map_err(|_| ApiError::NotFound)?;
                    let image = crate::image_processing::process_image(
                        &bytes,
                        "avatar.avif",
                        crate::image_processing::ImageOptions {
                            size,
                            crop: true,
                            quality: 75,
                            choose_smaller: false,
                        },
                    )?;
                    atomic_write(&variant, &image.bytes)?;
                }
                Ok(variant)
            })
            .await;
            match result {
                Ok(variant) => {
                    p = variant;
                    mime = Some("image/avif".into());
                }
                Err(err) => {
                    immutable = false;
                    log::warn!("avatar variant unavailable: {err}");
                }
            }
        }
    }

    let named = actix_files::NamedFile::open_async(p)
        .await
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ApiError::NotFound
            } else {
                ApiError::Internal
            }
        })?
        .use_last_modified(true)
        .prefer_utf8(true)
        .set_content_disposition(ContentDisposition {
            disposition: if query.original {
                DispositionType::Attachment
            } else {
                DispositionType::Inline
            },
            parameters: vec![DispositionParam::Filename(original.clone())],
        });

    let mut resp = named.into_response(&req);
    resp.headers_mut().insert(
        actix_web::http::header::CACHE_CONTROL,
        actix_web::http::header::HeaderValue::from_static(if immutable {
            "public, max-age=31536000, immutable"
        } else {
            "public, no-cache"
        }),
    );
    if let Some(m) = mime
        && let Ok(val) = actix_web::http::header::HeaderValue::from_str(&m)
    {
        resp.headers_mut()
            .insert(actix_web::http::header::CONTENT_TYPE, val);
    }
    Ok(resp)
}
