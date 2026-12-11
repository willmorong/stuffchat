use crate::push::PushRelayRuntime;
use crate::shareplay::SharePlayState;
use actix::{Actor, AsyncContext, Context, Handler, Message};
use std::collections::{HashMap, HashSet};

type SessionAddr = actix::Addr<super::session::WsSession>;

// Only the single close signal may bypass the bounded mailbox.
fn deliver<M>(slow: &mut HashSet<SessionAddr>, addr: &SessionAddr, message: M)
where
    M: Message<Result = ()> + Send + 'static,
    super::session::WsSession: Handler<M>,
    actix_web_actors::ws::WebsocketContext<super::session::WsSession>:
        actix::dev::ToEnvelope<super::session::WsSession, M>,
{
    if !slow.contains(addr) && matches!(addr.try_send(message), Err(actix::dev::SendError::Full(_)))
    {
        slow.insert(addr.clone());
        addr.do_send::<super::session::CloseSlowSession>(super::session::CloseSlowSession);
    }
}

pub struct ChatServer {
    rooms: HashMap<String, HashSet<actix::Addr<super::session::WsSession>>>,
    room_members: HashMap<String, HashSet<(String, String)>>, // channel_id -> set of (user_id, session_id)
    voice_participants: HashMap<String, HashSet<(String, String)>>, // channel_id -> set of (user_id, session_id)
    user_sessions: HashMap<String, HashMap<String, actix::Addr<super::session::WsSession>>>, // user_id -> { session_id -> addr }
    activities: crate::activities::ActivityManager,
    slow_sessions: HashSet<SessionAddr>,
    presence_db: Option<crate::db::Db>,
    pub shareplay_states: HashMap<String, SharePlayState>,
    bridge_runtime: Option<crate::bridge::BridgeRuntime>,
    push_runtime: Option<PushRelayRuntime>,
}

impl ChatServer {
    pub fn new(
        bridge_runtime: Option<crate::bridge::BridgeRuntime>,
        push_runtime: Option<PushRelayRuntime>,
    ) -> Self {
        Self {
            rooms: HashMap::new(),
            room_members: HashMap::new(),
            voice_participants: HashMap::new(),
            user_sessions: HashMap::new(),
            activities: Default::default(),
            slow_sessions: HashSet::new(),
            presence_db: None,
            shareplay_states: HashMap::new(),
            bridge_runtime,
            push_runtime,
        }
    }
}

impl Actor for ChatServer {
    type Context = Context<Self>;
    fn started(&mut self, ctx: &mut Self::Context) {
        ctx.run_interval(std::time::Duration::from_millis(10), |server, _ctx| {
            for (channel, snapshot) in server.activities.tick(std::time::Instant::now()) {
                server.send_activity(&channel, snapshot);
            }
        });
    }
}

impl ChatServer {
    fn update_presence(&self, user: String, status: &'static str) {
        let Some(db) = self.presence_db.clone() else {
            return;
        };
        // Timestamp at the transition so a delayed write cannot undo a reconnect.
        let now = chrono::Utc::now();
        actix::spawn(async move {
            if let Err(err) = sqlx::query(
                "INSERT INTO presence(user_id, last_heartbeat, status, updated_at)
                 VALUES (?, ?, ?, ?)
                 ON CONFLICT(user_id) DO UPDATE SET last_heartbeat = excluded.last_heartbeat,
                    status = excluded.status, updated_at = excluded.updated_at
                 WHERE excluded.updated_at > presence.updated_at",
            )
            .bind(user)
            .bind(now)
            .bind(status)
            .bind(now)
            .execute(&db.0)
            .await
            {
                log::warn!("Failed to update WebSocket presence: {err}");
            }
        });
    }

    fn active_user_ids_for_channel(&self, channel_id: &str, include_voice: bool) -> Vec<String> {
        let mut users = HashSet::new();
        if let Some(room_members) = self.room_members.get(channel_id) {
            for (user_id, _) in room_members {
                users.insert(user_id.clone());
            }
        }
        if include_voice {
            if let Some(voice_users) = self.voice_participants.get(channel_id) {
                for (user_id, _) in voice_users {
                    users.insert(user_id.clone());
                }
            }
        }
        users.into_iter().collect()
    }

    fn trigger_pending_downloads(&mut self, channel_id: String, ctx: &mut Context<Self>) {
        if let Some(state) = self.shareplay_states.get_mut(&channel_id) {
            let active_count = state
                .queue
                .iter()
                .filter(|i| i.download_status == "grabbing" || i.download_status == "downloading")
                .count();

            let slots = if active_count < 2 {
                2 - active_count
            } else {
                0
            };

            // Collect items to download (mark as grabbing first to prevent re-triggering)
            let mut to_download = Vec::new();
            for item in state.queue.iter_mut() {
                if to_download.len() >= slots {
                    break;
                }
                if item.download_status == "pending" {
                    item.download_status = "grabbing".to_string();
                    to_download.push((item.url.clone(), item.id.clone()));
                }
            }

            // Now spawn the downloads
            for (url, id) in to_download {
                log::info!(
                    "Triggering pending download: channel_id={}, id={}",
                    channel_id,
                    id
                );
                crate::shareplay::start_single_download(url, id, ctx.address(), channel_id.clone());
            }
        }
    }
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct Join {
    pub channel_id: String,
    pub addr: actix::Addr<super::session::WsSession>,
    pub user_id: String,
    pub session_id: String,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct Leave {
    pub channel_id: String,
    pub addr: actix::Addr<super::session::WsSession>,
    pub user_id: String,
    pub session_id: String,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct Broadcast {
    pub channel_id: String,
    pub payload: String,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct JoinVoice {
    pub channel_id: String,
    pub user_id: String,
    pub session_id: String,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct LeaveVoice {
    pub channel_id: String,
    pub user_id: String,
    pub session_id: String,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct Connect {
    pub db: crate::db::Db,
    pub user_id: String,
    pub session_id: String,
    pub addr: actix::Addr<super::session::WsSession>,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct Disconnect {
    pub user_id: String,
    pub session_id: String,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct DirectSignal {
    pub to_user_id: String,
    pub to_session_id: Option<String>,
    pub payload: String,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct CallSignal {
    pub channel_id: String,
    pub from_user_id: String,
    pub from_session_id: String,
    pub to_user_id: String,
    pub to_session_id: Option<String>,
    pub data: serde_json::Value,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct BroadcastAll {
    pub payload: String,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct NotifyUsers {
    pub user_ids: Vec<String>,
    pub payload: String,
    pub skip_channel: Option<String>,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct SharePlayAction {
    pub channel_id: String,
    pub user_id: String,
    pub action_type: String, // "play", "pause", "next", "prev", "seek", "add", "track", "toggle_repeat", "remove"
    pub data: Option<String>, // url for add, timestamp for seek, index for track
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct SharePlayDownloadResult {
    pub channel_id: String,
    pub id: String,
    pub success: bool,
    pub title: String,
    pub file_path: Option<String>,
    pub thumbnail_path: Option<String>,
    pub duration: u64,
    pub error: Option<String>,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct SharePlayMetadataResult {
    pub channel_id: String,
    pub id: String,
    pub success: bool,
    pub title: String,
    pub duration: u64,
    pub thumbnail_path: Option<String>,
    pub error: Option<String>,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct SharePlayPlaylistResult {
    pub channel_id: String,
    pub placeholder_id: String,
    pub entries: Vec<(String, String, u64)>, // url, title, duration
}

#[derive(Message)]
#[rtype(result = "Result<Option<String>, ()>")]
pub struct GetSharePlaySongId {
    pub channel_id: String,
}

#[derive(Message)]
#[rtype(result = "Result<Option<String>, ()>")]
pub struct GetSharePlaySongPath {
    pub song_id: String,
}

#[derive(Message)]
#[rtype(result = "Result<Option<String>, ()>")]
pub struct GetSharePlayThumbnailPath {
    pub item_id: String,
}

#[derive(Message)]
#[rtype(result = "Result<Vec<String>, ()>")]
pub struct GetChannelActiveUsers {
    pub channel_id: String,
    pub include_voice: bool,
}

impl Handler<Join> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: Join, _: &mut Context<Self>) {
        self.rooms
            .entry(msg.channel_id.clone())
            .or_default()
            .insert(msg.addr.clone());
        self.room_members
            .entry(msg.channel_id.clone())
            .or_default()
            .insert((msg.user_id, msg.session_id));

        // Send current voice participants to the joining user
        if let Some(voice_users) = self.voice_participants.get(&msg.channel_id) {
            // For room state, we still just send user IDs to avoid leaking session IDs unnecessarily
            // The frontend only needs to know who is in the room.
            // However, for signaling, it WILL need session IDs of others.
            // Let's include session IDs in room state too.
            let users_vec: Vec<(String, String)> = voice_users.iter().cloned().collect();
            deliver(
                &mut self.slow_sessions,
                &msg.addr,
                super::session::RoomState {
                    channel_id: msg.channel_id.clone(),
                    voice_users: users_vec,
                },
            );
        }

        // Send SharePlay state if exists
        if let Some(state) = self.shareplay_states.get(&msg.channel_id) {
            let payload = serde_json::json!({
                "type": "shareplay_state",
                "channel_id": msg.channel_id,
                "state": state
            })
            .to_string();
            deliver(
                &mut self.slow_sessions,
                &msg.addr,
                super::session::ServerMsg { payload },
            );
        }
    }
}
impl Handler<Leave> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: Leave, ctx: &mut Context<Self>) {
        if let Some(s) = self.rooms.get_mut(&msg.channel_id) {
            s.remove(&msg.addr);
            if s.is_empty() {
                self.rooms.remove(&msg.channel_id);
            }
        }
        if let Some(members) = self.room_members.get_mut(&msg.channel_id) {
            members.remove(&(msg.user_id.clone(), msg.session_id.clone()));
            if members.is_empty() {
                self.room_members.remove(&msg.channel_id);
            }
        }
        self.remove_voice(&msg.channel_id, &msg.user_id, &msg.session_id, ctx);
    }
}
impl Handler<Broadcast> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: Broadcast, _: &mut Context<Self>) {
        if let Some(sessions) = self.rooms.get(&msg.channel_id) {
            for s in sessions {
                deliver(
                    &mut self.slow_sessions,
                    s,
                    super::session::ServerMsg {
                        payload: msg.payload.clone(),
                    },
                );
            }
        }
    }
}

impl Handler<JoinVoice> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: JoinVoice, ctx: &mut Context<Self>) {
        log::info!(
            "ChatServer handling JoinVoice: user_id={}, channel_id={}",
            msg.user_id,
            msg.channel_id
        );
        let (inserted, user_already_in_call, channel_was_empty, users_vec) = {
            let voice_users = self
                .voice_participants
                .entry(msg.channel_id.clone())
                .or_default();
            let user_already_in_call = voice_users.iter().any(|(uid, _)| uid == &msg.user_id);
            let channel_was_empty = voice_users.is_empty();
            let inserted = voice_users.insert((msg.user_id.clone(), msg.session_id.clone()));
            let users_vec: Vec<(String, String)> = voice_users.iter().cloned().collect();
            (inserted, user_already_in_call, channel_was_empty, users_vec)
        };
        if let Some(addr) = self
            .user_sessions
            .get(&msg.user_id)
            .and_then(|sessions| sessions.get(&msg.session_id))
        {
            deliver(
                &mut self.slow_sessions,
                addr,
                super::session::RoomState {
                    channel_id: msg.channel_id.clone(),
                    voice_users: users_vec,
                },
            );
        }
        let mut snapshot = self.activities.join(&msg.channel_id);
        snapshot["joined"] = serde_json::json!(true);
        self.send_activity_to(&msg.user_id, &msg.session_id, snapshot);
        if inserted {
            if !user_already_in_call {
                if let Some(bridge_runtime) = &self.bridge_runtime {
                    bridge_runtime.record_call_joined(msg.channel_id.clone(), msg.user_id.clone());
                }
            }
            if channel_was_empty {
                if let Some(push_runtime) = &self.push_runtime {
                    push_runtime.record_call_started(
                        msg.channel_id.clone(),
                        msg.user_id.clone(),
                        self.active_user_ids_for_channel(&msg.channel_id, true),
                    );
                }
            }
            let payload = serde_json::json!({
                "type": "voice_joined",
                "channel_id": msg.channel_id,
                "user_id": msg.user_id,
                "session_id": msg.session_id
            })
            .to_string();
            ctx.notify(Broadcast {
                channel_id: msg.channel_id,
                payload,
            });
        }
    }
}

impl Handler<LeaveVoice> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: LeaveVoice, ctx: &mut Context<Self>) {
        self.remove_voice(&msg.channel_id, &msg.user_id, &msg.session_id, ctx);
    }
}

impl Handler<Connect> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: Connect, _: &mut Context<Self>) {
        self.presence_db.get_or_insert(msg.db);
        if !self.user_sessions.contains_key(&msg.user_id) {
            self.update_presence(msg.user_id.clone(), "online");
        }
        self.user_sessions
            .entry(msg.user_id)
            .or_default()
            .insert(msg.session_id, msg.addr);
    }
}

impl Handler<Disconnect> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: Disconnect, ctx: &mut Context<Self>) {
        let channels: Vec<_> = self.voice_participants.keys().cloned().collect();
        for channel in channels {
            self.remove_voice(&channel, &msg.user_id, &msg.session_id, ctx);
        }
        if let Some(sessions) = self.user_sessions.get_mut(&msg.user_id) {
            if let Some(addr) = sessions.remove(&msg.session_id) {
                self.slow_sessions.remove(&addr);
            }
            if sessions.is_empty() {
                self.user_sessions.remove(&msg.user_id);
                self.update_presence(msg.user_id, "offline");
            }
        }
    }
}

impl Handler<GetChannelActiveUsers> for ChatServer {
    type Result = Result<Vec<String>, ()>;

    fn handle(&mut self, msg: GetChannelActiveUsers, _: &mut Context<Self>) -> Self::Result {
        Ok(self.active_user_ids_for_channel(&msg.channel_id, msg.include_voice))
    }
}

impl Handler<DirectSignal> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: DirectSignal, _: &mut Context<Self>) {
        if let Some(sessions) = self.user_sessions.get(&msg.to_user_id) {
            if let Some(sid) = msg.to_session_id {
                if let Some(s) = sessions.get(&sid) {
                    deliver(
                        &mut self.slow_sessions,
                        s,
                        super::session::ServerMsg {
                            payload: msg.payload,
                        },
                    );
                }
            } else {
                for s in sessions.values() {
                    deliver(
                        &mut self.slow_sessions,
                        s,
                        super::session::ServerMsg {
                            payload: msg.payload.clone(),
                        },
                    );
                }
            }
        }
    }
}

impl Handler<CallSignal> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: CallSignal, _: &mut Context<Self>) {
        let Some(participants) = self.voice_participants.get(&msg.channel_id) else {
            return;
        };
        let sender_key = (msg.from_user_id.clone(), msg.from_session_id.clone());
        if !participants.contains(&sender_key) {
            log::debug!(
                "Dropping CallSignal from non-participant user_id={} session_id={} channel_id={}",
                msg.from_user_id,
                msg.from_session_id,
                msg.channel_id
            );
            return;
        }
        let Some(target_sessions) = self.user_sessions.get(&msg.to_user_id) else {
            return;
        };

        let mut send_to = |addr: &actix::Addr<super::session::WsSession>, target_sid: &str| {
            let payload = serde_json::json!({
                "type": "webrtc_signal",
                "channel_id": msg.channel_id,
                "from_user_id": msg.from_user_id,
                "from_session_id": msg.from_session_id,
                "to_session_id": target_sid,
                "data": msg.data,
            })
            .to_string();
            deliver(
                &mut self.slow_sessions,
                addr,
                super::session::ServerMsg { payload },
            );
        };

        if let Some(sid) = msg.to_session_id {
            if participants.contains(&(msg.to_user_id.clone(), sid.clone())) {
                if let Some(addr) = target_sessions.get(&sid) {
                    send_to(addr, &sid);
                }
            }
        } else {
            for (sid, addr) in target_sessions {
                if msg.to_user_id == msg.from_user_id && sid == &msg.from_session_id {
                    continue;
                }
                if participants.contains(&(msg.to_user_id.clone(), sid.clone())) {
                    send_to(addr, sid);
                }
            }
        }
    }
}

impl Handler<NotifyUsers> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: NotifyUsers, _: &mut Context<Self>) {
        let skip_addrs: HashSet<actix::Addr<super::session::WsSession>> = match &msg.skip_channel {
            Some(ch) => self.rooms.get(ch).cloned().unwrap_or_default(),
            None => HashSet::new(),
        };

        for uid in msg.user_ids {
            if let Some(sessions) = self.user_sessions.get(&uid) {
                for addr in sessions.values() {
                    // If skip_channel is set, check if this session is in that room
                    // Note: session instance identity (Addr) check
                    if msg.skip_channel.is_some() && skip_addrs.contains(addr) {
                        continue;
                    }
                    deliver(
                        &mut self.slow_sessions,
                        addr,
                        super::session::ServerMsg {
                            payload: msg.payload.clone(),
                        },
                    );
                }
            }
        }
    }
}

impl Handler<BroadcastAll> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: BroadcastAll, _: &mut Context<Self>) {
        for sessions in self.user_sessions.values() {
            for addr in sessions.values() {
                deliver(
                    &mut self.slow_sessions,
                    addr,
                    super::session::ServerMsg {
                        payload: msg.payload.clone(),
                    },
                );
            }
        }
    }
}

impl Handler<SharePlayAction> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: SharePlayAction, ctx: &mut Context<Self>) {
        let state = self
            .shareplay_states
            .entry(msg.channel_id.clone())
            .or_insert_with(SharePlayState::new);

        log::info!(
            "ChatServer handling SharePlayAction: channel_id={}, user_id={}, action={}",
            msg.channel_id,
            msg.user_id,
            msg.action_type
        );

        match msg.action_type.as_str() {
            "add" => {
                if let Some(url) = msg.data {
                    let id = state.add_item(url.clone());
                    // Trigger download
                    crate::shareplay::start_download(
                        url,
                        id,
                        ctx.address(),
                        msg.channel_id.clone(),
                    );
                }
            }
            "play" => state.play(),
            "pause" => state.pause(),
            "next" => state.next(),
            "prev" => state.prev(),
            "seek" => {
                if let Some(ts_str) = msg.data {
                    if let Ok(ts) = ts_str.parse::<f64>() {
                        state.seek(ts);
                    }
                }
            }
            "track" => {
                if let Some(idx_str) = msg.data {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        state.set_track(idx);
                    }
                }
            }
            "toggle_repeat" => state.toggle_repeat(),
            "remove" => {
                if let Some(idx_str) = msg.data {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        state.remove_item(idx);
                    }
                }
            }
            _ => {}
        }

        // Broadcast update
        let payload = serde_json::json!({
            "type": "shareplay_update",
            "channel_id": msg.channel_id,
            "state": state
        })
        .to_string();

        ctx.notify(Broadcast {
            channel_id: msg.channel_id,
            payload,
        });
    }
}

impl Handler<SharePlayDownloadResult> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: SharePlayDownloadResult, ctx: &mut Context<Self>) {
        log::info!(
            "ChatServer received SharePlayDownloadResult: channel_id={}, id={}, success={}",
            msg.channel_id,
            msg.id,
            msg.success
        );
        if let Some(state) = self.shareplay_states.get_mut(&msg.channel_id) {
            if msg.success {
                state.update_item_success(
                    &msg.id,
                    msg.title,
                    msg.file_path.unwrap_or_default(),
                    msg.thumbnail_path,
                    msg.duration,
                );
            } else {
                state.update_item_error(&msg.id, msg.error.unwrap_or("Unknown error".to_string()));
            }

            // Broadcast update
            let payload = serde_json::json!({
                "type": "shareplay_update",
                "channel_id": msg.channel_id,
                "state": state
            })
            .to_string();

            ctx.notify(Broadcast {
                channel_id: msg.channel_id.clone(),
                payload,
            });
        }

        // Always trigger next pending downloads even on success/failure
        self.trigger_pending_downloads(msg.channel_id, ctx);
    }
}

impl Handler<SharePlayPlaylistResult> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: SharePlayPlaylistResult, ctx: &mut Context<Self>) {
        log::info!(
            "ChatServer received SharePlayPlaylistResult: channel_id={}, entries={}",
            msg.channel_id,
            msg.entries.len()
        );
        if let Some(state) = self.shareplay_states.get_mut(&msg.channel_id) {
            // Remove placeholder
            let placeholder_idx = state.queue.iter().position(|i| i.id == msg.placeholder_id);
            if let Some(idx) = placeholder_idx {
                state.queue.remove(idx);
            }

            // Batch add items as pending
            for (url, title, duration) in msg.entries {
                let id = uuid::Uuid::new_v4().to_string();
                state.queue.push(crate::shareplay::QueueItem {
                    id,
                    url,
                    title,
                    file_path: None,
                    thumbnail_path: None,
                    download_error: None,
                    duration_seconds: duration,
                    download_status: "pending".to_string(),
                });
            }

            // Sync current index if it was pointing to the placeholder or empty
            if state.current_index.is_none() && !state.queue.is_empty() {
                state.current_index = Some(0);
            }

            // Broadcast update
            let payload = serde_json::json!({
                "type": "shareplay_update",
                "channel_id": msg.channel_id,
                "state": state
            })
            .to_string();

            ctx.notify(Broadcast {
                channel_id: msg.channel_id.clone(),
                payload,
            });

            // Trigger downloads
            self.trigger_pending_downloads(msg.channel_id, ctx);
        }
    }
}

impl Handler<SharePlayMetadataResult> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: SharePlayMetadataResult, ctx: &mut Context<Self>) {
        log::info!(
            "ChatServer received SharePlayMetadataResult: channel_id={}, id={}, success={}",
            msg.channel_id,
            msg.id,
            msg.success
        );
        if let Some(state) = self.shareplay_states.get_mut(&msg.channel_id) {
            if msg.success {
                state.update_item_metadata(&msg.id, msg.title, msg.duration, msg.thumbnail_path);
            } else {
                state.update_item_error(&msg.id, msg.error.unwrap_or("Unknown error".to_string()));
            }

            // Broadcast update
            let payload = serde_json::json!({
                "type": "shareplay_update",
                "channel_id": msg.channel_id,
                "state": state
            })
            .to_string();

            ctx.notify(Broadcast {
                channel_id: msg.channel_id.clone(),
                payload,
            });
        }

        // Always trigger next pending downloads
        self.trigger_pending_downloads(msg.channel_id, ctx);
    }
}

impl Handler<GetSharePlaySongId> for ChatServer {
    type Result = Result<Option<String>, ()>;

    fn handle(&mut self, msg: GetSharePlaySongId, _: &mut Context<Self>) -> Self::Result {
        if let Some(state) = self.shareplay_states.get(&msg.channel_id) {
            if let Some(idx) = state.current_index {
                if let Some(item) = state.queue.get(idx) {
                    return Ok(Some(item.id.clone()));
                }
            }
        }
        Ok(None)
    }
}

impl Handler<GetSharePlaySongPath> for ChatServer {
    type Result = Result<Option<String>, ()>;

    fn handle(&mut self, msg: GetSharePlaySongPath, _: &mut Context<Self>) -> Self::Result {
        // Search across all channels for this song ID
        for state in self.shareplay_states.values() {
            if let Some(item) = state.queue.iter().find(|i| i.id == msg.song_id) {
                return Ok(item.file_path.clone());
            }
        }
        Ok(None)
    }
}

impl Handler<GetSharePlayThumbnailPath> for ChatServer {
    type Result = Result<Option<String>, ()>;

    fn handle(&mut self, msg: GetSharePlayThumbnailPath, _: &mut Context<Self>) -> Self::Result {
        // Search across all channels for this item ID
        for state in self.shareplay_states.values() {
            if let Some(item) = state.queue.iter().find(|i| i.id == msg.item_id) {
                return Ok(item.thumbnail_path.clone());
            }
        }
        Ok(None)
    }
}

impl ChatServer {
    fn remove_voice(
        &mut self,
        channel_id: &str,
        user_id: &str,
        session_id: &str,
        ctx: &mut Context<Self>,
    ) {
        if let Some(voice_users) = self.voice_participants.get_mut(channel_id) {
            if voice_users.remove(&(user_id.to_string(), session_id.to_string())) {
                let empty = voice_users.is_empty();
                let activity_update = self.activities.depart(channel_id, session_id, empty);
                // Check if any other session of this user is still in the voice call
                let user_still_in_call = voice_users.iter().any(|(uid, _)| uid == user_id);

                if !user_still_in_call {
                    if let Some(bridge_runtime) = &self.bridge_runtime {
                        bridge_runtime
                            .record_call_left(channel_id.to_string(), user_id.to_string());
                    }
                }

                let payload = serde_json::json!({
                    "type": "voice_left",
                    "channel_id": channel_id,
                    "user_id": user_id,
                    "session_id": session_id,
                    "user_still_in_call": user_still_in_call
                })
                .to_string();
                ctx.notify(Broadcast {
                    channel_id: channel_id.to_string(),
                    payload,
                });

                if let Some(update) = activity_update {
                    self.send_activity(channel_id, update);
                }
                // If NO ONE is left in voice, clean up SharePlay
                if empty {
                    if let Some(state) = self.shareplay_states.remove(channel_id) {
                        crate::shareplay::cleanup_channel_files(&state);
                        log::info!("Cleaned up SharePlay for empty channel {}", channel_id);

                        // Notify clients
                        let clear_payload = serde_json::json!({
                            "type": "shareplay_cleared",
                            "channel_id": channel_id
                        })
                        .to_string();
                        ctx.notify(Broadcast {
                            channel_id: channel_id.to_string(),
                            payload: clear_payload,
                        });
                    }
                }
            }
        }
    }
    fn send_activity_to(&mut self, user: &str, session: &str, value: serde_json::Value) {
        if let Some(addr) = self.user_sessions.get(user).and_then(|s| s.get(session)) {
            deliver(
                &mut self.slow_sessions,
                addr,
                super::session::ActivityMsg { value },
            );
        }
    }
    fn send_activity(&mut self, channel: &str, value: serde_json::Value) {
        if let Some(members) = self.voice_participants.get(channel).cloned() {
            for (user, session) in members {
                self.send_activity_to(&user, &session, value.clone());
            }
        }
    }
}
#[derive(Message)]
#[rtype(result = "()")]
pub struct ActivityCommand {
    pub user_id: String,
    pub session_id: String,
    pub command: crate::activities::protocol::Command,
}
impl Handler<ActivityCommand> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: ActivityCommand, _: &mut Context<Self>) {
        let c = &msg.command;
        let outcome = if !self
            .voice_participants
            .get(&c.channel_id)
            .is_some_and(|m| m.contains(&(msg.user_id.clone(), msg.session_id.clone())))
        {
            Err("not_in_call")
        } else {
            self.activities.command(&msg.user_id, &msg.session_id, c)
        };
        let error = match outcome {
            Ok(value) => {
                if c.op == "sync" {
                    self.send_activity_to(&msg.user_id, &msg.session_id, value);
                } else {
                    self.send_activity(&c.channel_id, value);
                }
                None
            }
            Err(error) => Some(error),
        };
        self.send_activity_to(
            &msg.user_id,
            &msg.session_id,
            crate::activities::protocol::result(c, error),
        );
    }
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct RecheckVoicePermissions {
    pub user_id: Option<String>,
    pub channel_id: Option<String>,
}
impl Handler<RecheckVoicePermissions> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: RecheckVoicePermissions, _: &mut Context<Self>) {
        for (channel, members) in &self.voice_participants {
            if msg.channel_id.as_ref().is_some_and(|id| id != channel) {
                continue;
            }
            for (user, session) in members {
                if msg.user_id.as_ref().is_some_and(|id| id != user) {
                    continue;
                }
                if let Some(addr) = self.user_sessions.get(user).and_then(|s| s.get(session)) {
                    addr.do_send(super::session::RecheckVoicePermissions);
                }
            }
        }
    }
}

#[cfg(test)]
mod activity_tests {
    use super::*;
    use serde_json::json;

    #[actix_web::test]
    async fn activity_commands_require_exact_voice_session_and_last_leave_resets_call() {
        let mut server = ChatServer::new(None, None);
        let mut ctx = Context::<ChatServer>::new();
        let join = |session: &str| JoinVoice {
            channel_id: "room".into(),
            user_id: "user".into(),
            session_id: session.into(),
        };
        Handler::<JoinVoice>::handle(&mut server, join("first"), &mut ctx);
        let initial = server.activities.snapshot("room").unwrap();
        let command = crate::activities::protocol::Command {
            channel_id: "room".into(),
            call_id: initial["call_id"].as_str().unwrap().into(),
            activity_id: None,
            request_id: uuid::Uuid::new_v4().to_string(),
            op: "start".into(),
            data: json!({"kind":"paint","config":{}}),
        };
        // A channel subscriber and another socket of a joined user are both outsiders.
        server.room_members.insert(
            "room".into(),
            HashSet::from([("reader".into(), "reader-session".into())]),
        );
        for (user, session) in [
            ("reader", "reader-session"),
            ("user", "second"),
            ("other", "first"),
        ] {
            Handler::<ActivityCommand>::handle(
                &mut server,
                ActivityCommand {
                    user_id: user.into(),
                    session_id: session.into(),
                    command: command.clone(),
                },
                &mut ctx,
            );
            assert_eq!(server.activities.snapshot("room").unwrap(), initial);
        }
        Handler::<ActivityCommand>::handle(
            &mut server,
            ActivityCommand {
                user_id: "user".into(),
                session_id: "first".into(),
                command: command.clone(),
            },
            &mut ctx,
        );
        let active = server.activities.snapshot("room").unwrap();
        assert!(!active["active"].is_null());
        Handler::<JoinVoice>::handle(&mut server, join("second"), &mut ctx);
        Handler::<LeaveVoice>::handle(
            &mut server,
            LeaveVoice {
                channel_id: "room".into(),
                user_id: "user".into(),
                session_id: "first".into(),
            },
            &mut ctx,
        );
        assert_eq!(server.activities.snapshot("room").unwrap(), active);
        // Repeated removal must leave the remaining session's call intact.
        Handler::<LeaveVoice>::handle(
            &mut server,
            LeaveVoice {
                channel_id: "room".into(),
                user_id: "user".into(),
                session_id: "first".into(),
            },
            &mut ctx,
        );
        assert_eq!(server.activities.snapshot("room").unwrap(), active);
        Handler::<Disconnect>::handle(
            &mut server,
            Disconnect {
                user_id: "user".into(),
                session_id: "second".into(),
            },
            &mut ctx,
        );
        assert!(server.activities.snapshot("room").is_none());
        Handler::<JoinVoice>::handle(&mut server, join("third"), &mut ctx);
        let replacement = server.activities.snapshot("room").unwrap();
        assert_ne!(replacement["call_id"], initial["call_id"]);
        Handler::<ActivityCommand>::handle(
            &mut server,
            ActivityCommand {
                user_id: "user".into(),
                session_id: "third".into(),
                command,
            },
            &mut ctx,
        );
        assert_eq!(server.activities.snapshot("room").unwrap(), replacement);
    }
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct ActivityInput {
    pub user_id: String,
    pub session_id: String,
    pub input: crate::activities::protocol::Input,
}
impl Handler<ActivityInput> for ChatServer {
    type Result = ();
    fn handle(&mut self, msg: ActivityInput, _: &mut Context<Self>) {
        let input = &msg.input;
        let result = if !self
            .voice_participants
            .get(&input.channel_id)
            .is_some_and(|members| members.contains(&(msg.user_id.clone(), msg.session_id.clone())))
        {
            Err("not_in_call")
        } else {
            self.activities.input(
                &msg.user_id,
                &msg.session_id,
                input,
                std::time::Instant::now(),
            )
        };
        if let Err(error) = result {
            self.send_activity_to(
                &msg.user_id,
                &msg.session_id,
                crate::activities::protocol::input_error(input, error),
            );
        }
    }
}
