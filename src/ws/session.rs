use super::server::{
    Broadcast, CallSignal, ChatServer, Connect, Disconnect, Join, Leave, SharePlayAction,
};
use crate::{auth, config::Config, db::Db, models::role::PERM_JOIN_VOICE, permissions};
use actix::{
    Actor, ActorContext, ActorFutureExt, Addr, AsyncContext, Handler, Message, SpawnHandle,
    StreamHandler, WrapFuture,
};
use actix_web::{Error, HttpRequest, HttpResponse, web};
use actix_web_actors::ws;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const HEARTBEAT_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
const CLIENT_HEARTBEAT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

pub async fn ws_route(
    req: HttpRequest,
    stream: web::Payload,
    cfg: web::Data<Config>,
    db: web::Data<Db>,
    srv: web::Data<actix::Addr<ChatServer>>,
) -> Result<HttpResponse, Error> {
    let token = req
        .query_string()
        .split('&')
        .find_map(|kv| kv.split_once('='))
        .filter(|(k, _)| *k == "token")
        .map(|(_, v)| v.to_string());

    let claims = match token {
        Some(t) => auth::verify_access_token(&t, &cfg)
            .map_err(|_| actix_web::error::ErrorUnauthorized("bad token"))?,
        None => return Err(actix_web::error::ErrorUnauthorized("missing token")),
    };
    let user_id = claims.sub;
    if let Some(session_id) = claims.sid.as_deref() {
        if !auth::is_session_active(&db, &user_id, session_id)
            .await
            .map_err(|_| actix_web::error::ErrorUnauthorized("inactive session"))?
        {
            return Err(actix_web::error::ErrorUnauthorized("inactive session"));
        }
    }
    let _ = sqlx::query(
        "INSERT INTO presence(user_id, last_heartbeat, status, updated_at)
         VALUES (?, ?, 'online', ?)
         ON CONFLICT(user_id) DO UPDATE SET last_heartbeat = excluded.last_heartbeat, status = 'online', updated_at = excluded.updated_at"
    )
    .bind(&user_id).bind(Utc::now()).bind(Utc::now())
    .execute(&db.0).await;

    let session_id = uuid::Uuid::new_v4().to_string();
    let session = WsSession {
        user_id,
        session_id: session_id.clone(),
        server: srv.get_ref().clone(),
        joined: HashSet::new(),
        voice_channel: None,
        db: db.get_ref().clone(),
        cfg: cfg.get_ref().clone(),
        token_expires_at: claims.exp as i64,
        token_expiry_handle: None,
        auth_session_id: claims.sid,
        last_heartbeat: std::time::Instant::now(),
        activity_rate: (std::time::Instant::now(), 0),
        activity_input_rate: (std::time::Instant::now(), 0),
    };
    let (addr, resp) = ws::WsResponseBuilder::new(session, &req, stream).start_with_addr()?;

    // Send session_id and server_time to client (for clock sync)
    addr.do_send(ServerMsg {
        payload: serde_json::json!({
            "type": "connection_metadata",
            "session_id": session_id,
            "server_time": Utc::now().to_rfc3339()
        })
        .to_string(),
    });

    Ok(resp)
}

pub struct WsSession {
    activity_rate: (std::time::Instant, u32),
    activity_input_rate: (std::time::Instant, u32),
    pub user_id: String,
    pub session_id: String,
    pub server: Addr<ChatServer>,
    pub joined: HashSet<String>,
    pub voice_channel: Option<String>,
    pub db: Db,
    pub cfg: Config,
    pub token_expires_at: i64,
    token_expiry_handle: Option<SpawnHandle>,
    pub auth_session_id: Option<String>,
    last_heartbeat: std::time::Instant,
}

impl WsSession {
    fn schedule_token_expiry(&mut self, ctx: &mut ws::WebsocketContext<Self>) {
        if let Some(handle) = self.token_expiry_handle.take() {
            ctx.cancel_future(handle);
        }
        let seconds_left = (self.token_expires_at - Utc::now().timestamp()).max(0) as u64;
        self.token_expiry_handle = Some(ctx.run_later(
            std::time::Duration::from_secs(seconds_left),
            |_actor, ctx| ctx.stop(),
        ));
    }
}

impl Actor for WsSession {
    type Context = ws::WebsocketContext<Self>;
    fn started(&mut self, ctx: &mut Self::Context) {
        ctx.set_mailbox_capacity(128);
        log::info!("WsSession started: user_id={}", self.user_id);
        self.server.do_send(Connect {
            user_id: self.user_id.clone(),
            session_id: self.session_id.clone(),
            addr: ctx.address(),
        });
        self.schedule_token_expiry(ctx);
        ctx.run_interval(HEARTBEAT_CHECK_INTERVAL, |actor, ctx| {
            if actor.last_heartbeat.elapsed() > CLIENT_HEARTBEAT_TIMEOUT {
                log::info!(
                    "WsSession heartbeat timeout: user_id={} session_id={}",
                    actor.user_id,
                    actor.session_id
                );
                ctx.stop();
                return;
            }
            if let Some(session_id) = actor.auth_session_id.clone() {
                let db = actor.db.clone();
                let user_id = actor.user_id.clone();
                ctx.spawn(
                    async move {
                        auth::is_session_active(&db, &user_id, &session_id)
                            .await
                            .unwrap_or(false)
                    }
                    .into_actor(actor)
                    .map(|active, _actor, ctx| {
                        if !active {
                            ctx.stop();
                        }
                    }),
                );
            }
        });
    }
    fn stopped(&mut self, ctx: &mut Self::Context) {
        log::info!("WsSession stopped: user_id={}", self.user_id);
        self.server.do_send(Disconnect {
            user_id: self.user_id.clone(),
            session_id: self.session_id.clone(),
        });
        for ch in self.joined.drain() {
            self.server.do_send(Leave {
                channel_id: ch,
                addr: ctx.address(),
                user_id: self.user_id.clone(),
                session_id: self.session_id.clone(),
            });
        }
        if let Some(voice_ch) = self.voice_channel.take() {
            self.server.do_send(super::server::LeaveVoice {
                channel_id: voice_ch,
                user_id: self.user_id.clone(),
                session_id: self.session_id.clone(),
            });
        }
        // Set presence to offline on disconnect
        let user_id = self.user_id.clone();
        let db = self.db.clone();
        ctx.spawn(
            async move {
                let _ = sqlx::query(
                    "UPDATE presence SET status = 'offline', updated_at = ?, last_heartbeat = ? WHERE user_id = ?",
                )
                .bind(Utc::now())
                .bind(Utc::now())
                .bind(&user_id)
                .execute(&db.0)
                .await;
            }
            .into_actor(self),
        );
    }
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct ServerMsg {
    pub payload: String,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct RoomState {
    pub channel_id: String,
    pub voice_users: Vec<(String, String)>,
}

impl Handler<ServerMsg> for WsSession {
    type Result = ();
    fn handle(&mut self, msg: ServerMsg, ctx: &mut Self::Context) {
        ctx.text(msg.payload);
    }
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct ActivityMsg {
    pub value: serde_json::Value,
}
impl Handler<ActivityMsg> for WsSession {
    type Result = ();
    fn handle(&mut self, msg: ActivityMsg, ctx: &mut Self::Context) {
        // Permission removal may have completed while this delivery was queued.
        if msg.value["type"] != "activity_result"
            && msg.value["channel_id"].as_str() != self.voice_channel.as_deref()
        {
            return;
        }
        let payload = msg.value.to_string();
        if payload.len() > 2 * 1024 * 1024 {
            ctx.stop();
            return;
        }
        ctx.text(payload);
    }
}

impl Handler<RoomState> for WsSession {
    type Result = ();
    fn handle(&mut self, msg: RoomState, ctx: &mut Self::Context) {
        let payload = serde_json::json!({
            "type": "room_state",
            "channel_id": msg.channel_id,
            "voice_users": msg.voice_users
        })
        .to_string();
        ctx.text(payload);
    }
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct CloseSlowSession;
impl Handler<CloseSlowSession> for WsSession {
    type Result = ();
    fn handle(&mut self, _: CloseSlowSession, ctx: &mut Self::Context) {
        ctx.stop();
    }
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct RecheckVoicePermissions;
impl Handler<RecheckVoicePermissions> for WsSession {
    type Result = ();
    fn handle(&mut self, _: RecheckVoicePermissions, ctx: &mut Self::Context) {
        let Some(channel) = self.voice_channel.clone() else {
            return;
        };
        let db = self.db.clone();
        let user = self.user_id.clone();
        ctx.wait(
            async move { can_join_voice_call(&db, &user, &channel).await }
                .into_actor(self)
                .map(|allowed, actor, ctx| {
                    if !allowed {
                        if let Some(channel) = actor.voice_channel.take() {
                            actor.server.do_send(super::server::LeaveVoice {
                                channel_id: channel.clone(),
                                user_id: actor.user_id.clone(),
                                session_id: actor.session_id.clone(),
                            });
                            ctx.text(
                                serde_json::json!({"type":"voice_removed","channel_id":channel})
                                    .to_string(),
                            );
                        }
                    }
                }),
        );
    }
}

/// Check if user can read this channel
async fn can_read(db: &crate::db::Db, user_id: &str, channel_id: &str) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT can_read FROM channel_members JOIN channels ON channels.id = channel_members.channel_id WHERE channel_id = ? AND user_id = ? AND channels.deleted_at IS NULL",
    )
    .bind(channel_id)
    .bind(user_id)
    .fetch_optional(&db.0)
    .await
    .ok()
    .flatten()
    .map(|v| v != 0)
    .unwrap_or(false)
}

/// Check if user can write to this channel
async fn can_write(db: &crate::db::Db, user_id: &str, channel_id: &str) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT can_write FROM channel_members WHERE channel_id = ? AND user_id = ?",
    )
    .bind(channel_id)
    .bind(user_id)
    .fetch_optional(&db.0)
    .await
    .ok()
    .flatten()
    .map(|v| v != 0)
    .unwrap_or(false)
}

async fn can_join_voice_call(db: &crate::db::Db, user_id: &str, channel_id: &str) -> bool {
    can_read(db, user_id, channel_id).await
        && permissions::has_permission(db, user_id, PERM_JOIN_VOICE)
            .await
            .ok()
            .unwrap_or(false)
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientEvent {
    Join {
        channel_id: String,
    },
    Leave {
        channel_id: String,
    },
    ChatMessage {
        channel_id: String,
        content: String,
    },
    Typing {
        channel_id: String,
        started: bool,
    },
    WebrtcSignal {
        channel_id: String,
        to_user_id: String,
        to_session_id: Option<String>,
        data: serde_json::Value,
    },
    JoinCall {
        channel_id: String,
    },
    LeaveCall {
        channel_id: String,
    },
    #[serde(rename = "shareplay_action")]
    SharePlayAction {
        channel_id: String,
        action_type: String,
        data: Option<String>,
    },
    ActivityCommand(crate::activities::protocol::Command),
    ActivityInput(crate::activities::protocol::Input),
    Reauth {
        token: String,
    },
    Ping,
}

impl StreamHandler<Result<ws::Message, ws::ProtocolError>> for WsSession {
    fn handle(&mut self, msg: Result<ws::Message, ws::ProtocolError>, ctx: &mut Self::Context) {
        self.last_heartbeat = std::time::Instant::now();
        match msg {
            Ok(ws::Message::Text(text)) => {
                log::debug!("WsSession received text: {}", text);
                if let Ok(ev) = serde_json::from_str::<ClientEvent>(&text) {
                    match ev {
                        ClientEvent::Join { channel_id } => {
                            let db = self.db.clone();
                            let user_id = self.user_id.clone();
                            let session_id = self.session_id.clone();
                            let server = self.server.clone();
                            let addr = ctx.address();
                            let cid = channel_id.clone();
                            ctx.spawn(
                                async move {
                                    if can_read(&db, &user_id, &cid).await {
                                        server.do_send(Join {
                                            channel_id: cid,
                                            addr,
                                            user_id: user_id.clone(),
                                            session_id: session_id.clone(),
                                        });
                                    } else {
                                        log::warn!(
                                            "User {} denied access to channel {}",
                                            user_id,
                                            cid
                                        );
                                    }
                                }
                                .into_actor(self),
                            );
                            // Track channel subscription locally
                            self.joined.insert(channel_id);
                        }
                        ClientEvent::Leave { channel_id } => {
                            if self.joined.remove(&channel_id) {
                                self.server.do_send(Leave {
                                    channel_id,
                                    addr: ctx.address(),
                                    user_id: self.user_id.clone(),
                                    session_id: self.session_id.clone(),
                                });
                            }
                        }
                        ClientEvent::ChatMessage {
                            channel_id,
                            content,
                        } => {
                            let db = self.db.clone();
                            let user_id = self.user_id.clone();
                            let server = self.server.clone();
                            ctx.spawn(
                                async move {
                                    if can_write(&db, &user_id, &channel_id).await
                                        && permissions::has_permission(
                                            &db,
                                            &user_id,
                                            crate::models::role::PERM_POST_MESSAGES,
                                        )
                                        .await
                                        .unwrap_or(false)
                                    {
                                        let payload = serde_json::json!({
                                            "type": "chat_message",
                                            "channel_id": channel_id,
                                            "user_id": user_id,
                                            "content": content,
                                        })
                                        .to_string();
                                        server.do_send(Broadcast {
                                            channel_id,
                                            payload,
                                        });
                                    } else {
                                        log::warn!(
                                            "User {} denied write to channel {}",
                                            user_id,
                                            channel_id
                                        );
                                    }
                                }
                                .into_actor(self),
                            );
                        }
                        ClientEvent::Typing {
                            channel_id,
                            started,
                        } => {
                            let db = self.db.clone();
                            let user_id = self.user_id.clone();
                            let server = self.server.clone();
                            ctx.spawn(
                                async move {
                                    if can_read(&db, &user_id, &channel_id).await {
                                        let payload = serde_json::json!({
                                            "type": "typing",
                                            "channel_id": channel_id,
                                            "user_id": user_id,
                                            "started": started
                                        })
                                        .to_string();
                                        server.do_send(Broadcast {
                                            channel_id,
                                            payload,
                                        });
                                    }
                                }
                                .into_actor(self),
                            );
                        }
                        ClientEvent::WebrtcSignal {
                            channel_id,
                            to_user_id,
                            to_session_id,
                            data,
                        } => {
                            self.server.do_send(CallSignal {
                                channel_id,
                                from_user_id: self.user_id.clone(),
                                from_session_id: self.session_id.clone(),
                                to_user_id,
                                to_session_id,
                                data,
                            });
                        }
                        ClientEvent::ActivityInput(input) => {
                            if self.activity_input_rate.0.elapsed().as_secs() >= 1 {
                                self.activity_input_rate = (std::time::Instant::now(), 0);
                            }
                            self.activity_input_rate.1 += 1;
                            let error = if text.len() > 16 * 1024 {
                                Some("invalid_payload")
                            } else if self.activity_input_rate.1 > 30 {
                                Some("rate_limited")
                            } else {
                                None
                            };
                            if let Some(error) = error {
                                ctx.text(
                                    crate::activities::protocol::input_error(&input, error)
                                        .to_string(),
                                );
                                return;
                            }
                            let db = self.db.clone();
                            let user = self.user_id.clone();
                            let channel = input.channel_id.clone();
                            ctx.wait(async move { can_join_voice_call(&db, &user, &channel).await }
                                .into_actor(self).map(move |allowed, actor, ctx| {
                                    if allowed {
                                        actor.server.do_send(super::server::ActivityInput {
                                            user_id: actor.user_id.clone(), session_id: actor.session_id.clone(), input,
                                        });
                                    } else {
                                        actor.server.do_send(super::server::LeaveVoice {
                                            channel_id: input.channel_id.clone(), user_id: actor.user_id.clone(), session_id: actor.session_id.clone(),
                                        });
                                        if actor.voice_channel.as_deref() == Some(&input.channel_id) {
                                            actor.voice_channel = None;
                                            ctx.text(serde_json::json!({"type":"voice_removed","channel_id":input.channel_id}).to_string());
                                        }
                                        ctx.text(crate::activities::protocol::input_error(&input, "forbidden").to_string());
                                    }
                                }));
                        }
                        ClientEvent::ActivityCommand(command) => {
                            if self.activity_rate.0.elapsed().as_secs() >= 1 {
                                self.activity_rate = (std::time::Instant::now(), 0);
                            }
                            self.activity_rate.1 += 1;
                            let error = if text.len() > 16 * 1024 {
                                Some("invalid_payload")
                            } else if self.activity_rate.1 > 60 {
                                Some("rate_limited")
                            } else {
                                None
                            };
                            if let Some(error) = error {
                                ctx.text(
                                    crate::activities::protocol::result(&command, Some(error))
                                        .to_string(),
                                );
                                return;
                            }
                            let db = self.db.clone();
                            let user = self.user_id.clone();
                            let channel = command.channel_id.clone();
                            ctx.wait(async move {
                                can_join_voice_call(&db, &user, &channel).await
                            }.into_actor(self).map(move |allowed, actor, ctx| {
                                if allowed {
                                    actor.server.do_send(super::server::ActivityCommand {
                                        user_id: actor.user_id.clone(), session_id: actor.session_id.clone(), command,
                                    });
                                } else {
                                    actor.server.do_send(super::server::LeaveVoice {
                                        channel_id: command.channel_id.clone(), user_id: actor.user_id.clone(), session_id: actor.session_id.clone(),
                                    });
                                    if actor.voice_channel.as_deref() == Some(&command.channel_id) {
                                        actor.voice_channel = None;
                                        ctx.text(serde_json::json!({"type":"voice_removed","channel_id":command.channel_id}).to_string());
                                    }
                                    ctx.text(crate::activities::protocol::result(&command, Some("forbidden")).to_string());
                                }
                            }));
                        }
                        ClientEvent::Reauth { token } => {
                            let claims = match auth::verify_access_token(&token, &self.cfg) {
                                Ok(claims) if claims.sub == self.user_id => claims,
                                _ => {
                                    ctx.text(
                                        serde_json::json!({
                                            "type": "reauth_error",
                                            "error": "unauthorized"
                                        })
                                        .to_string(),
                                    );
                                    return;
                                }
                            };
                            let db = self.db.clone();
                            let user_id = self.user_id.clone();
                            let expected_sid = self.auth_session_id.clone();
                            ctx.wait(
                                async move {
                                    if let Some(ref sid) = claims.sid {
                                        if let Some(ref existing) = expected_sid {
                                            if existing != sid {
                                                return None;
                                            }
                                        }
                                        if !auth::is_session_active(&db, &user_id, sid)
                                            .await
                                            .unwrap_or(false)
                                        {
                                            return None;
                                        }
                                    } else if expected_sid.is_some() {
                                        return None;
                                    }
                                    Some((claims.exp as i64, claims.sid))
                                }
                                .into_actor(self)
                                .map(|result, actor, ctx| {
                                    if let Some((exp, sid)) = result {
                                        actor.token_expires_at = exp;
                                        actor.auth_session_id = sid;
                                        actor.schedule_token_expiry(ctx);
                                        ctx.text(
                                            serde_json::json!({
                                                "type": "reauth_ok",
                                                "expires_at": exp
                                            })
                                            .to_string(),
                                        );
                                    } else {
                                        ctx.text(
                                            serde_json::json!({
                                                "type": "reauth_error",
                                                "error": "inactive_session"
                                            })
                                            .to_string(),
                                        );
                                    }
                                }),
                            );
                        }
                        ClientEvent::Ping => {
                            ctx.text(r#"{"type":"pong"}"#);
                        }
                        ClientEvent::JoinCall { channel_id } => {
                            log::info!(
                                "WsSession handling JoinCall: user_id={}, session_id={}, channel_id={}",
                                self.user_id,
                                self.session_id,
                                channel_id
                            );
                            let db = self.db.clone();
                            let user = self.user_id.clone();
                            let channel = channel_id.clone();
                            ctx.wait(
                                async move { can_join_voice_call(&db, &user, &channel).await }
                                    .into_actor(self)
                                    .map(move |allowed, actor, ctx| {
                                        if allowed {
                                            if let Some(previous) =
                                                actor.voice_channel.replace(channel_id.clone())
                                            {
                                                if previous != channel_id {
                                                    actor.server.do_send(
                                                        super::server::LeaveVoice {
                                                            channel_id: previous,
                                                            user_id: actor.user_id.clone(),
                                                            session_id: actor.session_id.clone(),
                                                        },
                                                    );
                                                }
                                            }
                                            actor.server.do_send(super::server::JoinVoice {
                                                channel_id,
                                                user_id: actor.user_id.clone(),
                                                session_id: actor.session_id.clone(),
                                            });
                                        } else {
                                            ctx.text(serde_json::json!({"type":"voice_removed","channel_id":channel_id}).to_string());
                                        }
                                    }),
                            );
                        }

                        ClientEvent::LeaveCall { channel_id } => {
                            log::info!(
                                "WsSession handling LeaveCall: user_id={}, session_id={}, channel_id={}",
                                self.user_id,
                                self.session_id,
                                channel_id
                            );
                            if self.voice_channel.as_deref() == Some(&channel_id) {
                                self.voice_channel = None;
                                self.server.do_send(super::server::LeaveVoice {
                                    channel_id,
                                    user_id: self.user_id.clone(),
                                    session_id: self.session_id.clone(),
                                });
                            }
                        }
                        ClientEvent::SharePlayAction {
                            channel_id,
                            action_type,
                            data,
                        } => {
                            let db = self.db.clone();
                            let user_id = self.user_id.clone();
                            let server = self.server.clone();
                            let cid = channel_id.clone();
                            ctx.spawn(
                                async move {
                                    if can_join_voice_call(&db, &user_id, &cid).await {
                                        log::info!("WsSession sending SharePlayAction to server: user_id={}, channel_id={}, action={}", user_id, cid, action_type);
                                        server.do_send(SharePlayAction {
                                            channel_id: cid,
                                            user_id,
                                            action_type,
                                            data,
                                        });
                                    }
                                }
                                .into_actor(self),
                            );
                        }
                    }
                }
            }
            Ok(ws::Message::Ping(bytes)) => ctx.pong(&bytes),
            Ok(ws::Message::Close(_)) => ctx.stop(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use chrono::Utc;

    async fn setup_db() -> Db {
        let path = std::env::temp_dir().join(format!(
            "stuffchat-ws-session-test-{}.sqlite3",
            uuid::Uuid::new_v4()
        ));
        Db::connect_and_migrate(path.to_str().expect("temp db path"))
            .await
            .expect("init db")
    }

    async fn insert_user(db: &Db, id: &str, username: &str) {
        sqlx::query(
            "INSERT INTO users(id, username, email, password_hash, created_at, updated_at)
             VALUES (?, ?, ?, 'legacy-hash', ?, ?)",
        )
        .bind(id)
        .bind(username)
        .bind(format!("{username}@example.com"))
        .bind(Utc::now())
        .bind(Utc::now())
        .execute(&db.0)
        .await
        .expect("insert user");
    }

    #[tokio::test]
    async fn can_join_voice_call_requires_read_membership_and_join_voice_permission() {
        let db = setup_db().await;
        insert_user(&db, "voice-user", "voice-user").await;
        let now = Utc::now();

        sqlx::query(
            "INSERT INTO channels(id, name, is_voice, is_private, created_by, created_at) VALUES (?, ?, 1, 0, ?, ?)",
        )
        .bind("channel-voice")
        .bind("voice-room")
        .bind("voice-user")
        .bind(now)
        .execute(&db.0)
        .await
        .expect("insert channel");

        assert!(!can_join_voice_call(&db, "voice-user", "channel-voice").await);

        sqlx::query(
            "INSERT INTO channel_members(channel_id, user_id, can_read, can_write, can_manage) VALUES (?, ?, 1, 1, 0)",
        )
        .bind("channel-voice")
        .bind("voice-user")
        .execute(&db.0)
        .await
        .expect("insert membership");
        assert!(!can_join_voice_call(&db, "voice-user", "channel-voice").await);

        let role_id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO roles(id, name, permissions, created_at) VALUES (?, 'can-join-voice', ?, ?)",
        )
        .bind(&role_id)
        .bind(crate::models::role::PERM_JOIN_VOICE)
        .bind(now)
        .execute(&db.0)
        .await
        .expect("insert voice role");
        sqlx::query("INSERT INTO user_roles(user_id, role_id) VALUES (?, ?)")
            .bind("voice-user")
            .bind(&role_id)
            .execute(&db.0)
            .await
            .expect("assign voice role");

        assert!(can_join_voice_call(&db, "voice-user", "channel-voice").await);
    }
}
