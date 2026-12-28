use crate::client::Client;
use crate::error::{Error, Result};
use crate::models::{BotCommand, Event, Message, PresenceStatus, Reaction};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::future::Future;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use url::Url;

const REAUTH_LEEWAY_SECS: i64 = 90;

#[derive(Debug, Clone)]
pub struct BotConfig {
    /// Ignore `MessageCreated` events authored by the bot itself (default: `true`).
    pub ignore_self: bool,
    /// Automatically send WS `join` for the bot's channels on connect/reconnect (default: `true`).
    pub auto_join_channels: bool,
    /// Optional explicit list of channel IDs to join instead of joining all accessible channels.
    pub channels: Option<Vec<String>>,
    /// Interval for WebSocket `ping` frames (default: 20s; server timeout is 60s).
    pub heartbeat_interval: Duration,
    /// Interval for REST `/api/presence/heartbeat` calls (default: 30s).
    pub presence_interval: Duration,
    /// Initial backoff delay before reconnecting (default: 1s).
    pub initial_reconnect_delay: Duration,
    /// Maximum backoff delay between reconnect attempts (default: 30s).
    pub max_reconnect_delay: Duration,
}

impl Default for BotConfig {
    fn default() -> Self {
        Self {
            ignore_self: true,
            auto_join_channels: true,
            channels: None,
            heartbeat_interval: Duration::from_secs(20),
            presence_interval: Duration::from_secs(30),
            initial_reconnect_delay: Duration::from_secs(1),
            max_reconnect_delay: Duration::from_secs(30),
        }
    }
}

/// Handle passed to [`EventHandler`] callbacks for sending messages, typing indicators, and WS commands.
#[derive(Clone)]
pub struct Context {
    pub client: Client,
    ws_tx: mpsc::Sender<String>,
    self_user_id: String,
}

impl Context {
    pub fn self_user_id(&self) -> &str {
        &self.self_user_id
    }

    pub async fn send_message(
        &self,
        channel_id: &str,
        content: impl Into<String>,
    ) -> Result<String> {
        self.client.send_message(channel_id, content).await
    }

    pub async fn reply(&self, message: &Message, content: impl Into<String>) -> Result<String> {
        self.client
            .reply(&message.channel_id, &message.id, content)
            .await
    }

    pub async fn edit_message(&self, message_id: &str, content: impl Into<String>) -> Result<()> {
        self.client.edit_message(message_id, content).await
    }

    pub async fn react(&self, message_id: &str, emoji: &str) -> Result<Vec<Reaction>> {
        self.client.toggle_reaction(message_id, emoji).await
    }

    pub async fn send_typing(&self, channel_id: &str, started: bool) -> Result<()> {
        let payload = json!({
            "type": "typing",
            "channel_id": channel_id,
            "started": started,
        })
        .to_string();
        self.ws_tx
            .send(payload)
            .await
            .map_err(|_| Error::ChannelClosed)
    }

    pub async fn join_channel_ws(&self, channel_id: &str) -> Result<()> {
        let payload = json!({
            "type": "join",
            "channel_id": channel_id,
        })
        .to_string();
        self.ws_tx
            .send(payload)
            .await
            .map_err(|_| Error::ChannelClosed)
    }

    pub async fn leave_channel_ws(&self, channel_id: &str) -> Result<()> {
        let payload = json!({
            "type": "leave",
            "channel_id": channel_id,
        })
        .to_string();
        self.ws_tx
            .send(payload)
            .await
            .map_err(|_| Error::ChannelClosed)
    }
}

/// Implement this trait to build an event-driven Stuffchat bot.
#[async_trait]
pub trait EventHandler: Send + Sync {
    async fn on_ready(&self, _ctx: &Context, _session_id: &str) {}
    async fn on_message(&self, _ctx: &Context, _message: Message) {}
    async fn on_message_edited(
        &self,
        _ctx: &Context,
        _id: String,
        _channel_id: String,
        _content: String,
        _edited_at: DateTime<Utc>,
    ) {
    }
    async fn on_message_deleted(&self, _ctx: &Context, _id: String, _channel_id: String) {}
    async fn on_reaction_updated(
        &self,
        _ctx: &Context,
        _message_id: String,
        _channel_id: String,
        _reactions: Vec<Reaction>,
    ) {
    }
    async fn on_event(&self, _ctx: &Context, _event: Event) {}
}

/// High-level bot runner with auto-reconnect, keepalive, token refresh, and event dispatch.
pub struct Bot {
    client: Client,
    config: BotConfig,
    commands: Option<Vec<BotCommand>>,
}

impl Bot {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            config: BotConfig::default(),
            commands: None,
        }
    }

    pub fn with_config(mut self, config: BotConfig) -> Self {
        self.config = config;
        self
    }

    pub fn ignore_self(mut self, ignore: bool) -> Self {
        self.config.ignore_self = ignore;
        self
    }

    /// Register these slash commands with the server when the bot starts.
    pub fn with_commands(mut self, commands: Vec<BotCommand>) -> Self {
        self.commands = Some(commands);
        self
    }

    /// Run the bot until Ctrl-C is received.
    pub async fn run<H: EventHandler>(self, handler: H) -> Result<()> {
        self.run_until(handler, async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
    }

    /// Run the bot until `shutdown` resolves.
    pub async fn run_until<H, F>(self, handler: H, shutdown: F) -> Result<()>
    where
        H: EventHandler,
        F: Future<Output = ()>,
    {
        if let Some(commands) = &self.commands {
            self.client.register_commands(commands).await?;
        }
        let mut conn = self.client.connect_ws(self.config.clone()).await;
        let ctx = conn.context();
        let ignore_self = self.config.ignore_self;

        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                _ = &mut shutdown => {
                    conn.shutdown();
                    break;
                }
                maybe_event = conn.next_event() => {
                    let Some(event) = maybe_event else {
                        break;
                    };
                    dispatch_event(&handler, &ctx, event, ignore_self).await;
                }
            }
        }
        Ok(())
    }
}

/// Streaming WebSocket connection for bots that prefer a `while let Some(ev) = ws.next_event().await` loop.
pub struct WsConnection {
    ctx: Context,
    events_rx: mpsc::Receiver<Event>,
    shutdown_tx: watch::Sender<bool>,
}

impl WsConnection {
    pub fn context(&self) -> Context {
        self.ctx.clone()
    }

    pub async fn next_event(&mut self) -> Option<Event> {
        self.events_rx.recv().await
    }

    pub async fn send_typing(&self, channel_id: &str, started: bool) -> Result<()> {
        self.ctx.send_typing(channel_id, started).await
    }

    pub async fn join_channel(&self, channel_id: &str) -> Result<()> {
        self.ctx.join_channel_ws(channel_id).await
    }

    pub async fn leave_channel(&self, channel_id: &str) -> Result<()> {
        self.ctx.leave_channel_ws(channel_id).await
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for WsConnection {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Client {
    /// Open an auto-reconnecting WebSocket connection and return an event stream handle.
    pub async fn connect_ws(&self, config: BotConfig) -> WsConnection {
        let self_user_id = self.user_id().await;
        let (events_tx, events_rx) = mpsc::channel(256);
        let (ws_tx, ws_rx) = mpsc::channel(128);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let ctx = Context {
            client: self.clone(),
            ws_tx,
            self_user_id,
        };

        let client = self.clone();
        tokio::spawn(async move {
            run_ws_supervisor(client, config, events_tx, ws_rx, shutdown_rx).await;
        });

        WsConnection {
            ctx,
            events_rx,
            shutdown_tx,
        }
    }
}

async fn dispatch_event<H: EventHandler>(
    handler: &H,
    ctx: &Context,
    event: Event,
    ignore_self: bool,
) {
    match &event {
        Event::ConnectionMetadata { session_id, .. } => {
            handler.on_ready(ctx, session_id).await;
        }
        Event::MessageCreated(msg) => {
            if ignore_self && msg.user_id == ctx.self_user_id {
                return;
            }
            handler.on_message(ctx, msg.clone()).await;
        }
        Event::MessageEdited {
            id,
            channel_id,
            content,
            edited_at,
        } => {
            handler
                .on_message_edited(
                    ctx,
                    id.clone(),
                    channel_id.clone(),
                    content.clone(),
                    *edited_at,
                )
                .await;
        }
        Event::MessageDeleted { id, channel_id, .. } => {
            handler
                .on_message_deleted(ctx, id.clone(), channel_id.clone())
                .await;
        }
        Event::ReactionUpdated {
            message_id,
            channel_id,
            reactions,
        } => {
            handler
                .on_reaction_updated(
                    ctx,
                    message_id.clone(),
                    channel_id.clone(),
                    reactions.clone(),
                )
                .await;
        }
        _ => {}
    }

    handler.on_event(ctx, event).await;
}

async fn run_ws_supervisor(
    client: Client,
    config: BotConfig,
    events_tx: mpsc::Sender<Event>,
    mut ws_rx: mpsc::Receiver<String>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut backoff = config.initial_reconnect_delay;

    while !*shutdown_rx.borrow() {
        let token = match client.access_token().await {
            Ok(t) => t,
            Err(err) => {
                log::warn!("Bot failed to acquire access token for WS: {err}");
                if sleep_or_shutdown(backoff, &mut shutdown_rx).await {
                    break;
                }
                backoff = (backoff * 2).min(config.max_reconnect_delay);
                continue;
            }
        };

        let ws_url = match build_ws_url(client.base_url(), &token) {
            Ok(url) => url,
            Err(err) => {
                log::error!("Invalid WebSocket URL: {err}");
                break;
            }
        };

        let ws_stream = match connect_async(ws_url.as_str()).await {
            Ok((stream, _)) => stream,
            Err(err) => {
                log::warn!("WebSocket connect failed: {err}; retrying in {:?}", backoff);
                if sleep_or_shutdown(backoff, &mut shutdown_rx).await {
                    break;
                }
                backoff = (backoff * 2).min(config.max_reconnect_delay);
                continue;
            }
        };

        log::info!("Connected to Stuffchat WebSocket");
        let (mut write, mut read) = ws_stream.split();

        let mut ping_interval = tokio::time::interval(config.heartbeat_interval);
        ping_interval.tick().await;
        let mut presence_interval = tokio::time::interval(config.presence_interval);
        presence_interval.tick().await;

        let mut current_token = token;
        let mut next_reauth = compute_reauth_deadline(client.token_expires_at().await);
        let reauth_sleep = tokio::time::sleep_until(next_reauth);
        tokio::pin!(reauth_sleep);

        let mut should_exit = false;

        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        let _ = write.send(WsMessage::Close(None)).await;
                        should_exit = true;
                        break;
                    }
                }
                outgoing = ws_rx.recv() => {
                    let Some(text) = outgoing else {
                        should_exit = true;
                        break;
                    };
                    if let Err(err) = write.send(WsMessage::Text(text)).await {
                        log::warn!("WebSocket send error: {err}");
                        break;
                    }
                }
                _ = ping_interval.tick() => {
                    if let Err(err) = write.send(WsMessage::Text(r#"{"type":"ping"}"#.to_string())).await {
                        log::warn!("WebSocket ping send error: {err}");
                        break;
                    }
                }
                _ = presence_interval.tick() => {
                    let c = client.clone();
                    tokio::spawn(async move {
                        if let Err(err) = c.set_presence(PresenceStatus::Online).await {
                            log::debug!("Presence heartbeat failed: {err}");
                        }
                    });
                }
                _ = &mut reauth_sleep => {
                    match client.force_refresh_token(&current_token).await {
                        Ok(new_token) => {
                            current_token = new_token;
                            let payload = json!({ "type": "reauth", "token": current_token }).to_string();
                            if let Err(err) = write.send(WsMessage::Text(payload)).await {
                                log::warn!("WebSocket reauth send error: {err}");
                                break;
                            }
                            next_reauth = compute_reauth_deadline(client.token_expires_at().await);
                            reauth_sleep.as_mut().reset(next_reauth);
                        }
                        Err(err) => {
                            log::warn!("Proactive token refresh failed: {err}; reconnecting");
                            break;
                        }
                    }
                }
                incoming = read.next() => {
                    match incoming {
                        Some(Ok(WsMessage::Text(text))) => {
                            match Event::parse(&text) {
                                Ok(event) => {
                                    match &event {
                                        Event::ConnectionMetadata { .. } => {
                                            backoff = config.initial_reconnect_delay;
                                            let c = client.clone();
                                            tokio::spawn(async move {
                                                let _ = c.set_presence(PresenceStatus::Online).await;
                                            });
                                            if config.auto_join_channels {
                                                let channel_ids = match &config.channels {
                                                    Some(ids) => ids.clone(),
                                                    None => client
                                                        .list_channels()
                                                        .await
                                                        .map(|chs| chs.into_iter().map(|c| c.id).collect())
                                                        .unwrap_or_default(),
                                                };
                                                for cid in channel_ids {
                                                    let join = json!({ "type": "join", "channel_id": cid }).to_string();
                                                    if let Err(err) = write.send(WsMessage::Text(join)).await {
                                                        log::warn!("Failed to join channel {cid}: {err}");
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        Event::ReauthOk { expires_at } => {
                                            next_reauth = compute_reauth_deadline(Some(*expires_at));
                                            reauth_sleep.as_mut().reset(next_reauth);
                                        }
                                        Event::ReauthError { error } => {
                                            log::warn!("WebSocket reauth rejected: {error}; reconnecting");
                                            break;
                                        }
                                        _ => {}
                                    }

                                    if events_tx.send(event).await.is_err() {
                                        should_exit = true;
                                        break;
                                    }
                                }
                                Err(err) => {
                                    log::debug!("Ignoring unparseable WS message: {err}");
                                }
                            }
                        }
                        Some(Ok(WsMessage::Ping(bytes))) => {
                            if let Err(err) = write.send(WsMessage::Pong(bytes)).await {
                                log::warn!("WebSocket pong send error: {err}");
                                break;
                            }
                        }
                        Some(Ok(WsMessage::Close(_))) | None => {
                            log::info!("WebSocket closed by server");
                            break;
                        }
                        Some(Err(err)) => {
                            log::warn!("WebSocket read error: {err}");
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }

        if should_exit || *shutdown_rx.borrow() {
            break;
        }

        if sleep_or_shutdown(backoff, &mut shutdown_rx).await {
            break;
        }
        backoff = (backoff * 2).min(config.max_reconnect_delay);
    }
}

async fn sleep_or_shutdown(delay: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(delay) => false,
        res = shutdown_rx.changed() => res.is_err() || *shutdown_rx.borrow(),
    }
}

fn compute_reauth_deadline(expires_at: Option<i64>) -> Instant {
    let secs = match expires_at {
        Some(exp) => (exp - Utc::now().timestamp() - REAUTH_LEEWAY_SECS).max(5) as u64,
        None => 12 * 60,
    };
    Instant::now() + Duration::from_secs(secs)
}

pub(crate) fn build_ws_url(base_url: &Url, token: &str) -> Result<Url> {
    let mut ws = base_url
        .join("ws")
        .map_err(|e| Error::InvalidUrl(e.to_string()))?;
    let scheme = match ws.scheme() {
        "https" => "wss",
        "http" => "ws",
        other => return Err(Error::InvalidUrl(format!("unsupported scheme: {other}"))),
    };
    ws.set_scheme(scheme)
        .map_err(|_| Error::InvalidUrl("failed to switch scheme to ws".into()))?;
    ws.query_pairs_mut().append_pair("token", token);
    Ok(ws)
}
