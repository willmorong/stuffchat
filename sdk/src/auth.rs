use crate::error::{Error, Result};
use crate::models::AuthResponse;
use base64::Engine as _;
use chrono::Utc;
use reqwest::StatusCode;
use serde::Serialize;
use tokio::sync::Mutex;
use url::Url;

const REFRESH_LEEWAY_SECS: i64 = 90;

#[derive(Clone)]
struct Credentials {
    username_or_email: String,
    password: String,
}

#[derive(Clone)]
struct TokenState {
    access_token: String,
    refresh_token_id: String,
    refresh_token: String,
    user_id: String,
    expires_at: Option<i64>,
}

pub(crate) struct AuthManager {
    http: reqwest::Client,
    base_url: Url,
    credentials: Credentials,
    state: Mutex<TokenState>,
}

#[derive(Serialize)]
struct LoginBody<'a> {
    username_or_email: &'a str,
    password: &'a str,
}

#[derive(Serialize)]
struct RefreshBody<'a> {
    refresh_token_id: &'a str,
    refresh_token: &'a str,
}

impl AuthManager {
    pub(crate) async fn login(
        http: reqwest::Client,
        base_url: Url,
        username_or_email: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<Self> {
        let credentials = Credentials {
            username_or_email: username_or_email.into(),
            password: password.into(),
        };
        let auth = Self::request_login(&http, &base_url, &credentials).await?;
        let state = TokenState::from_auth(auth);
        Ok(Self {
            http,
            base_url,
            credentials,
            state: Mutex::new(state),
        })
    }

    pub(crate) async fn user_id(&self) -> String {
        self.state.lock().await.user_id.clone()
    }

    pub(crate) async fn expires_at(&self) -> Option<i64> {
        self.state.lock().await.expires_at
    }

    pub(crate) async fn access_token(&self) -> Result<String> {
        let mut guard = self.state.lock().await;
        if guard.needs_refresh() {
            let next = self.refresh_or_relogin(&guard).await?;
            *guard = next;
        }
        Ok(guard.access_token.clone())
    }

    /// Force a token refresh if the current access token still matches `failed_token`.
    /// Prevents concurrent 401 retries from double-rotating the same refresh token.
    pub(crate) async fn force_refresh(&self, failed_token: &str) -> Result<String> {
        let mut guard = self.state.lock().await;
        if guard.access_token != failed_token && !guard.needs_refresh() {
            return Ok(guard.access_token.clone());
        }
        let next = self.refresh_or_relogin(&guard).await?;
        let token = next.access_token.clone();
        *guard = next;
        Ok(token)
    }

    async fn refresh_or_relogin(&self, current: &TokenState) -> Result<TokenState> {
        let refresh_url = self
            .base_url
            .join("api/auth/refresh")
            .map_err(|e| Error::InvalidUrl(e.to_string()))?;

        let resp = self
            .http
            .post(refresh_url)
            .json(&RefreshBody {
                refresh_token_id: &current.refresh_token_id,
                refresh_token: &current.refresh_token,
            })
            .send()
            .await?;

        if resp.status().is_success() {
            let auth: AuthResponse = resp.json().await?;
            return Ok(TokenState::from_auth(auth));
        }

        if resp.status() == StatusCode::UNAUTHORIZED || resp.status() == StatusCode::FORBIDDEN {
            log::info!("Refresh token rejected, re-authenticating with credentials");
            let auth = Self::request_login(&self.http, &self.base_url, &self.credentials).await?;
            return Ok(TokenState::from_auth(auth));
        }

        let status = resp.status().as_u16();
        let message = resp.text().await.unwrap_or_default();
        Err(Error::Api { status, message })
    }

    async fn request_login(
        http: &reqwest::Client,
        base_url: &Url,
        creds: &Credentials,
    ) -> Result<AuthResponse> {
        let login_url = base_url
            .join("api/auth/login")
            .map_err(|e| Error::InvalidUrl(e.to_string()))?;

        let resp = http
            .post(login_url)
            .json(&LoginBody {
                username_or_email: &creds.username_or_email,
                password: &creds.password,
            })
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let body = resp.text().await.unwrap_or_default();
            if status == 401 {
                return Err(Error::Auth(format!("login failed: {body}")));
            }
            return Err(Error::Api {
                status,
                message: body,
            });
        }

        Ok(resp.json().await?)
    }
}

impl TokenState {
    fn from_auth(auth: AuthResponse) -> Self {
        let expires_at = decode_jwt_exp(&auth.access_token);
        Self {
            access_token: auth.access_token,
            refresh_token_id: auth.refresh_token_id,
            refresh_token: auth.refresh_token,
            user_id: auth.user_id,
            expires_at,
        }
    }

    fn needs_refresh(&self) -> bool {
        let Some(exp) = self.expires_at else {
            return false;
        };
        exp - Utc::now().timestamp() <= REFRESH_LEEWAY_SECS
    }
}

pub(crate) fn decode_jwt_exp(token: &str) -> Option<i64> {
    let payload_b64 = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload_b64))
        .ok()?;
    let json: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    json.get("exp").and_then(|v| v.as_i64())
}
