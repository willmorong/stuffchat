use crate::auth::AuthManager;
use crate::error::{Error, Result};
use crate::models::{
    BotCommand, Channel, ChannelCommand, ChannelMember, Me, Message, MessageIdResponse,
    PresenceStatus, Reaction, RegisterCommandsResponse, SearchResponse, SendMessageRequest,
    ToggleReactionResponse, UploadResponse, User, UserPresence,
};
use reqwest::{RequestBuilder, Response, StatusCode, multipart};
use serde::de::DeserializeOwned;
use serde_json::json;
use std::sync::Arc;
use url::Url;

struct ClientInner {
    http: reqwest::Client,
    base_url: Url,
    auth: AuthManager,
}

/// Async REST client for a Stuffchat server with automatic JWT refresh.
#[derive(Clone)]
pub struct Client {
    inner: Arc<ClientInner>,
}

impl Client {
    /// Authenticate against a Stuffchat server and return a ready-to-use client.
    pub async fn login(
        base_url: &str,
        username_or_email: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<Self> {
        let base_url = normalize_base_url(base_url)?;
        let http = reqwest::Client::new();
        let auth = AuthManager::login(http.clone(), base_url.clone(), username_or_email, password)
            .await?;

        Ok(Self {
            inner: Arc::new(ClientInner {
                http,
                base_url,
                auth,
            }),
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.inner.base_url
    }

    pub async fn user_id(&self) -> String {
        self.inner.auth.user_id().await
    }

    pub(crate) async fn access_token(&self) -> Result<String> {
        self.inner.auth.access_token().await
    }

    pub(crate) async fn force_refresh_token(&self, failed_token: &str) -> Result<String> {
        self.inner.auth.force_refresh(failed_token).await
    }

    pub(crate) async fn token_expires_at(&self) -> Option<i64> {
        self.inner.auth.expires_at().await
    }

    fn endpoint(&self, path: &str) -> Result<Url> {
        self.inner
            .base_url
            .join(path.trim_start_matches('/'))
            .map_err(|e| Error::InvalidUrl(e.to_string()))
    }

    async fn send_authed<F>(&self, build: F) -> Result<Response>
    where
        F: Fn(&reqwest::Client) -> RequestBuilder,
    {
        let token = self.inner.auth.access_token().await?;
        let resp = build(&self.inner.http).bearer_auth(&token).send().await?;

        let resp = if resp.status() == StatusCode::UNAUTHORIZED {
            let refreshed = self.inner.auth.force_refresh(&token).await?;
            build(&self.inner.http)
                .bearer_auth(&refreshed)
                .send()
                .await?
        } else {
            resp
        };

        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }

        Ok(resp)
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = self.endpoint(path)?;
        let resp = self.send_authed(|http| http.get(url.clone())).await?;
        Ok(resp.json().await?)
    }

    pub async fn me(&self) -> Result<Me> {
        self.get_json("api/users/me").await
    }

    pub async fn list_users(&self) -> Result<Vec<User>> {
        self.get_json("api/users").await
    }

    pub async fn get_user(&self, user_id: &str) -> Result<User> {
        let path = format!("api/users/{}", urlencoding::encode(user_id));
        self.get_json(&path).await
    }

    pub async fn list_channels(&self) -> Result<Vec<Channel>> {
        self.get_json("api/channels").await
    }

    pub async fn list_channel_members(&self, channel_id: &str) -> Result<Vec<ChannelMember>> {
        let path = format!("api/channels/{}/members", urlencoding::encode(channel_id));
        self.get_json(&path).await
    }

    pub async fn join_channel(&self, channel_id: &str) -> Result<()> {
        let url = self.endpoint(&format!(
            "api/channels/{}/join",
            urlencoding::encode(channel_id)
        ))?;
        self.send_authed(|http| http.post(url.clone())).await?;
        Ok(())
    }

    pub async fn leave_channel(&self, channel_id: &str) -> Result<()> {
        let url = self.endpoint(&format!(
            "api/channels/{}/leave",
            urlencoding::encode(channel_id)
        ))?;
        self.send_authed(|http| http.post(url.clone())).await?;
        Ok(())
    }

    pub async fn list_messages(
        &self,
        channel_id: &str,
        before: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Vec<Message>> {
        let mut url = self.endpoint(&format!(
            "api/channels/{}/messages",
            urlencoding::encode(channel_id)
        ))?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(before) = before {
                pairs.append_pair("before", before);
            }
            if let Some(limit) = limit {
                pairs.append_pair("limit", &limit.to_string());
            }
        }
        let resp = self.send_authed(|http| http.get(url.clone())).await?;
        Ok(resp.json().await?)
    }

    pub async fn get_message(&self, message_id: &str) -> Result<Message> {
        let path = format!("api/messages/{}", urlencoding::encode(message_id));
        self.get_json(&path).await
    }

    /// Send a plain/Markdown text message to a channel and return its message ID.
    pub async fn send_message(
        &self,
        channel_id: &str,
        content: impl Into<String>,
    ) -> Result<String> {
        self.send_message_with_options(channel_id, SendMessageRequest::text(content))
            .await
    }

    /// Reply to a specific message in a channel and return the new message ID.
    pub async fn reply(
        &self,
        channel_id: &str,
        replying_to: impl Into<String>,
        content: impl Into<String>,
    ) -> Result<String> {
        self.send_message_with_options(
            channel_id,
            SendMessageRequest::text(content).reply_to(replying_to),
        )
        .await
    }

    /// Send a message with full options (content, file_id, replying_to, client_message_id).
    pub async fn send_message_with_options(
        &self,
        channel_id: &str,
        request: SendMessageRequest,
    ) -> Result<String> {
        let url = self.endpoint(&format!(
            "api/channels/{}/messages",
            urlencoding::encode(channel_id)
        ))?;
        let resp = self
            .send_authed(|http| http.post(url.clone()).json(&request))
            .await?;
        let parsed: MessageIdResponse = resp.json().await?;
        Ok(parsed.id)
    }

    pub async fn edit_message(&self, message_id: &str, content: impl Into<String>) -> Result<()> {
        let url = self.endpoint(&format!(
            "api/messages/{}",
            urlencoding::encode(message_id)
        ))?;
        let body = json!({ "content": content.into() });
        self.send_authed(|http| http.patch(url.clone()).json(&body))
            .await?;
        Ok(())
    }

    pub async fn delete_message(&self, message_id: &str) -> Result<()> {
        let url = self.endpoint(&format!(
            "api/messages/{}",
            urlencoding::encode(message_id)
        ))?;
        self.send_authed(|http| http.delete(url.clone())).await?;
        Ok(())
    }

    pub async fn search_messages(
        &self,
        query: &str,
        tz: Option<&str>,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<SearchResponse> {
        let mut url = self.endpoint("api/messages/search")?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("q", query);
            if let Some(tz) = tz {
                pairs.append_pair("tz", tz);
            }
            if let Some(limit) = limit {
                pairs.append_pair("limit", &limit.to_string());
            }
            if let Some(cursor) = cursor {
                pairs.append_pair("cursor", cursor);
            }
        }
        let resp = self.send_authed(|http| http.get(url.clone())).await?;
        Ok(resp.json().await?)
    }

    pub async fn toggle_reaction(&self, message_id: &str, emoji: &str) -> Result<Vec<Reaction>> {
        let url = self.endpoint(&format!(
            "api/messages/{}/reactions/{}",
            urlencoding::encode(message_id),
            urlencoding::encode(emoji)
        ))?;
        let resp = self.send_authed(|http| http.put(url.clone())).await?;
        let parsed: ToggleReactionResponse = resp.json().await?;
        Ok(parsed.reactions)
    }

    pub async fn list_reactions(&self, message_id: &str) -> Result<Vec<Reaction>> {
        let path = format!(
            "api/messages/{}/reactions",
            urlencoding::encode(message_id)
        );
        self.get_json(&path).await
    }

    /// Upload a file and return its `file_id` for attaching to messages.
    pub async fn upload_file(&self, filename: &str, bytes: Vec<u8>) -> Result<String> {
        let url = self.endpoint("api/files")?;
        let filename = filename.to_string();
        let resp = self
            .send_authed(|http| {
                let part = multipart::Part::bytes(bytes.clone()).file_name(filename.clone());
                let form = multipart::Form::new().part("file", part);
                http.post(url.clone()).multipart(form)
            })
            .await?;
        let parsed: UploadResponse = resp.json().await?;
        Ok(parsed.file_id)
    }

    /// Download a file given a relative `/files/{id}/{name}` path or full URL.
    pub async fn download_file(&self, file_url: &str) -> Result<Vec<u8>> {
        let url = if file_url.starts_with("http://") || file_url.starts_with("https://") {
            Url::parse(file_url).map_err(|e| Error::InvalidUrl(e.to_string()))?
        } else {
            self.endpoint(file_url)?
        };
        let resp = self.send_authed(|http| http.get(url.clone())).await?;
        Ok(resp.bytes().await?.to_vec())
    }

    pub async fn set_presence(&self, status: PresenceStatus) -> Result<()> {
        let url = self.endpoint("api/presence/heartbeat")?;
        let body = json!({ "status": status.as_str() });
        self.send_authed(|http| http.post(url.clone()).json(&body))
            .await?;
        Ok(())
    }

    pub async fn get_users_presence(&self, user_ids: &[&str]) -> Result<Vec<UserPresence>> {
        let mut url = self.endpoint("api/presence/users")?;
        if !user_ids.is_empty() {
            url.query_pairs_mut()
                .append_pair("ids", &user_ids.join(","));
        }
        let resp = self.send_authed(|http| http.get(url.clone())).await?;
        Ok(resp.json().await?)
    }

    /// Declaratively replace this bot's registered slash commands so clients can recommend them.
    pub async fn register_commands(&self, commands: &[BotCommand]) -> Result<Vec<BotCommand>> {
        let url = self.endpoint("api/bots/commands")?;
        let body = json!({ "commands": commands });
        let resp = self
            .send_authed(|http| http.put(url.clone()).json(&body))
            .await?;
        let parsed: RegisterCommandsResponse = resp.json().await?;
        Ok(parsed.commands)
    }

    /// List all registered bot commands across the server.
    pub async fn list_bot_commands(&self) -> Result<Vec<ChannelCommand>> {
        self.get_json("api/bots/commands").await
    }

    /// List registered slash commands for bots that are members of `channel_id`.
    pub async fn list_channel_commands(&self, channel_id: &str) -> Result<Vec<ChannelCommand>> {
        let path = format!("api/channels/{}/commands", urlencoding::encode(channel_id));
        self.get_json(&path).await
    }
}

pub(crate) fn normalize_base_url(raw: &str) -> Result<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidUrl("base URL cannot be empty".into()));
    }
    let with_slash = if trimmed.ends_with('/') {
        trimmed.to_string()
    } else {
        format!("{trimmed}/")
    };
    let parsed = Url::parse(&with_slash).map_err(|e| Error::InvalidUrl(e.to_string()))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed),
        scheme => Err(Error::InvalidUrl(format!("unsupported scheme: {scheme}"))),
    }
}

async fn parse_api_error(resp: Response) -> Error {
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    let message = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
        .unwrap_or(text);
    Error::Api { status, message }
}
