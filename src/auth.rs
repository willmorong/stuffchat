use crate::config::Config;
use crate::db::Db;
use crate::errors::ApiError;
use actix_web::{FromRequest, HttpRequest, dev::Payload};
use argon2::password_hash::{PasswordHash, SaltString, rand_core::OsRng};
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use chrono::{Duration, Utc};
use futures_util::future::LocalBoxFuture;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use sqlx::Row;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String, // user_id
    pub exp: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
}

// Bound Argon2 memory across all HTTP workers, even if a request is cancelled.
async fn run_argon2<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let permit = SLOTS.acquire().await.map_err(|_| ApiError::Internal)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        job()
    })
    .await
    .map_err(|err| {
        log::error!("Argon2 worker failed: {err}");
        ApiError::Internal
    })?
}

pub async fn hash_password(plain: &str) -> Result<String, ApiError> {
    let plain = plain.to_owned();
    run_argon2(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(plain.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|_| ApiError::Internal)
    })
    .await
}

pub async fn verify_password(hash: &str, plain: &str) -> Result<bool, ApiError> {
    let (hash, plain) = (hash.to_owned(), plain.to_owned());
    run_argon2(move || {
        Ok(PasswordHash::new(&hash).is_ok_and(|parsed| {
            Argon2::default()
                .verify_password(plain.as_bytes(), &parsed)
                .is_ok()
        }))
    })
    .await
}

pub fn create_access_token(user_id: &str, cfg: &Config) -> Result<String, ApiError> {
    create_access_token_for_session(user_id, None, cfg)
}

pub fn create_access_token_for_session(
    user_id: &str,
    session_id: Option<&str>,
    cfg: &Config,
) -> Result<String, ApiError> {
    let exp = (Utc::now() + Duration::minutes(15)).timestamp() as usize;
    let claims = Claims {
        sub: user_id.to_string(),
        exp,
        sid: session_id.map(str::to_owned),
    };
    jsonwebtoken::encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(cfg.jwt_secret_bytes()),
    )
    .map_err(|_| ApiError::Internal)
}

pub fn verify_access_token(token: &str, cfg: &Config) -> Result<Claims, ApiError> {
    let mut v = Validation::new(Algorithm::HS256);
    v.validate_exp = true;
    jsonwebtoken::decode::<Claims>(token, &DecodingKey::from_secret(cfg.jwt_secret_bytes()), &v)
        .map(|data| data.claims)
        .map_err(|_| ApiError::Unauthorized)
}

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: String,
    pub session_id: Option<String>,
}

impl FromRequest for AuthUser {
    type Error = ApiError;
    type Future = LocalBoxFuture<'static, Result<Self, Self::Error>>;

    fn from_request(req: &HttpRequest, _: &mut Payload) -> Self::Future {
        let cfg = req.app_data::<actix_web::web::Data<Config>>().cloned();
        let db = req.app_data::<actix_web::web::Data<Db>>().cloned();
        let token = req
            .headers()
            .get("Authorization")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .map(str::to_owned);
        Box::pin(async move {
            let cfg = cfg.ok_or(ApiError::Internal)?;
            let claims =
                verify_access_token(token.as_deref().ok_or(ApiError::Unauthorized)?, &cfg)?;
            if let Some(session_id) = claims.sid.as_deref() {
                let db = db.ok_or(ApiError::Internal)?;
                if !is_session_active(&db, &claims.sub, session_id).await? {
                    return Err(ApiError::Unauthorized);
                }
            }
            Ok(AuthUser {
                user_id: claims.sub,
                session_id: claims.sid,
            })
        })
    }
}

// Refresh tokens
pub async fn create_refresh_token(db: &Db, user_id: &str) -> Result<(String, String), ApiError> {
    create_refresh_token_in_family(db, user_id, None).await
}

async fn create_refresh_token_in_family(
    db: &Db,
    user_id: &str,
    family_id: Option<&str>,
) -> Result<(String, String), ApiError> {
    let token_raw = uuid::Uuid::new_v4().to_string() + &uuid::Uuid::new_v4().to_string();
    let token_hash = hash_password(&token_raw).await?;
    let id = uuid::Uuid::new_v4().to_string();
    let family_id = family_id.unwrap_or(&id).to_string();
    let created_at = chrono::Utc::now();
    let expires_at = created_at + chrono::Duration::days(30);

    sqlx::query("INSERT INTO refresh_tokens(id, user_id, token_hash, created_at, expires_at, family_id) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&id)
        .bind(user_id)
        .bind(&token_hash)
        .bind(created_at)
        .bind(expires_at)
        .bind(family_id)
        .execute(&db.0).await?;

    Ok((id, token_raw))
}

pub async fn verify_and_rotate_refresh_token(
    db: &Db,
    token_id: &str,
    token_raw: &str,
) -> Result<(String, String, String, String), ApiError> {
    let row = sqlx::query(
        "SELECT user_id, token_hash, expires_at, revoked_at, COALESCE(family_id, id) AS family_id FROM refresh_tokens WHERE id = ?",
    )
    .bind(token_id)
    .fetch_optional(&db.0)
    .await?;

    let row = row.ok_or(ApiError::Unauthorized)?;
    let user_id: String = row.get("user_id");
    let token_hash: String = row.get("token_hash");
    let expires_at: chrono::DateTime<chrono::Utc> = row.get("expires_at");
    let revoked_at: Option<chrono::DateTime<chrono::Utc>> = row.get("revoked_at");
    let family_id: String = row.get("family_id");

    if revoked_at.is_some() || chrono::Utc::now() > expires_at {
        return Err(ApiError::Unauthorized);
    }
    if !verify_password(&token_hash, token_raw).await? {
        return Err(ApiError::Unauthorized);
    }
    let new_raw = uuid::Uuid::new_v4().to_string() + &uuid::Uuid::new_v4().to_string();
    let new_hash = hash_password(&new_raw).await?;
    let new_id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now();
    let expires_at = now + chrono::Duration::days(30);
    let mut tx = db.0.begin().await?;
    let revoked =
        sqlx::query("UPDATE refresh_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL")
            .bind(now)
            .bind(token_id)
            .execute(&mut *tx)
            .await?;
    if revoked.rows_affected() != 1 {
        return Err(ApiError::Unauthorized);
    }
    sqlx::query("INSERT INTO refresh_tokens(id, user_id, token_hash, created_at, expires_at, family_id) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&new_id).bind(&user_id).bind(new_hash).bind(now).bind(expires_at).bind(&family_id)
        .execute(&mut *tx).await?;
    tx.commit().await?;

    Ok((user_id, new_id, new_raw, family_id))
}

pub async fn is_session_active(db: &Db, user_id: &str, session_id: &str) -> Result<bool, ApiError> {
    let active = sqlx::query_scalar::<_, i64>(
        "SELECT EXISTS(SELECT 1 FROM refresh_tokens WHERE user_id = ? AND COALESCE(family_id, id) = ? AND revoked_at IS NULL AND expires_at >= ?)",
    )
    .bind(user_id).bind(session_id).bind(chrono::Utc::now())
    .fetch_one(&db.0).await?;
    Ok(active != 0)
}

pub async fn revoke_user_sessions(db: &Db, user_id: &str) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE refresh_tokens SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL",
    )
    .bind(chrono::Utc::now())
    .bind(user_id)
    .execute(&db.0)
    .await?;
    Ok(())
}

pub async fn cleanup_refresh_tokens(db: &Db) -> Result<u64, ApiError> {
    let result =
        sqlx::query("DELETE FROM refresh_tokens WHERE revoked_at IS NOT NULL OR expires_at < ?")
            .bind(chrono::Utc::now())
            .execute(&db.0)
            .await?;

    Ok(result.rows_affected())
}
