mod common;

use actix::Actor;
use actix_web::{App, HttpServer, test, web};
use serde_json::{Value, json};
use std::net::TcpListener;
use std::time::Duration;
use stuffchat::config::{IceServerConfig, default_ice_servers};
use stuffchat::models::role::PERM_JOIN_VOICE;
use stuffchat::ws::server::{CallSignal, ChatServer, JoinVoice, LeaveVoice};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct MiniWsClient {
    stream: TcpStream,
}

impl MiniWsClient {
    async fn connect(addr: std::net::SocketAddr, token: &str) -> Self {
        let mut stream = TcpStream::connect(addr).await.expect("tcp connect");
        let req = format!(
            "GET /ws?token={token} HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .await
            .expect("write upgrade");

        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while !buf.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).await.expect("read handshake");
            buf.push(byte[0]);
        }
        let header = String::from_utf8_lossy(&buf);
        assert!(
            header.starts_with("HTTP/1.1 101"),
            "expected 101 Switching Protocols, got: {header}"
        );
        Self { stream }
    }

    async fn send_json(&mut self, value: Value) {
        let payload = value.to_string().into_bytes();
        let mask = [0x37u8, 0xfa, 0x21, 0x3d];
        let mut frame = Vec::with_capacity(payload.len() + 10);
        frame.push(0x81); // FIN + text frame
        if payload.len() < 126 {
            frame.push(0x80 | (payload.len() as u8));
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&frame).await.expect("write ws frame");
    }

    async fn recv_json(&mut self) -> Value {
        loop {
            let mut hdr = [0u8; 2];
            self.stream.read_exact(&mut hdr).await.expect("read ws hdr");
            let opcode = hdr[0] & 0x0f;
            let masked = (hdr[1] & 0x80) != 0;
            let mut len = (hdr[1] & 0x7f) as usize;
            if len == 126 {
                let mut ext = [0u8; 2];
                self.stream.read_exact(&mut ext).await.expect("read len16");
                len = u16::from_be_bytes(ext) as usize;
            } else if len == 127 {
                let mut ext = [0u8; 8];
                self.stream.read_exact(&mut ext).await.expect("read len64");
                len = u64::from_be_bytes(ext) as usize;
            }
            let mask = if masked {
                let mut m = [0u8; 4];
                self.stream.read_exact(&mut m).await.expect("read mask");
                Some(m)
            } else {
                None
            };
            let mut data = vec![0u8; len];
            self.stream.read_exact(&mut data).await.expect("read body");
            if let Some(m) = mask {
                for (i, b) in data.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
            if opcode == 0x1 {
                return serde_json::from_slice(&data).expect("parse ws json");
            }
            if opcode == 0x9 {
                // Reply to ping with pong
                let mut pong = vec![0x8a, 0x80, 0, 0, 0, 0];
                pong.truncate(6);
                let _ = self.stream.write_all(&pong).await;
            }
        }
    }

    async fn recv_type(&mut self, expected: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let v = self.recv_json().await;
                if v.get("type").and_then(Value::as_str) == Some(expected) {
                    return v;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for message type `{expected}`"))
    }

    async fn assert_no_message_of_type(&mut self, forbidden: &str, window: Duration) {
        let res = tokio::time::timeout(window, async {
            loop {
                let v = self.recv_json().await;
                if v.get("type").and_then(Value::as_str) == Some(forbidden) {
                    return v;
                }
            }
        })
        .await;
        assert!(
            res.is_err(),
            "unexpectedly received `{forbidden}`: {:?}",
            res.ok()
        );
    }
}

async fn grant_voice_permission(ctx: &common::TestContext, user_id: &str) {
    let role_id = format!("voice-role-{user_id}");
    sqlx::query(
        "INSERT INTO roles(id, name, permissions, created_at) VALUES (?, ?, ?, ?)
         ON CONFLICT(name) DO UPDATE SET permissions = excluded.permissions",
    )
    .bind(&role_id)
    .bind(format!("voice-{user_id}"))
    .bind(PERM_JOIN_VOICE)
    .bind(chrono::Utc::now())
    .execute(&ctx.db.0)
    .await
    .expect("insert voice role");
    common::grant_role(&ctx.db, user_id, &role_id).await;
}

async fn add_channel_member(ctx: &common::TestContext, channel_id: &str, user_id: &str) {
    sqlx::query(
        "INSERT OR REPLACE INTO channel_members(channel_id, user_id, can_read, can_write, can_manage)
         VALUES (?, ?, 1, 1, 0)",
    )
    .bind(channel_id)
    .bind(user_id)
    .execute(&ctx.db.0)
    .await
    .expect("insert channel member");
}

#[actix_web::test]
async fn call_config_requires_auth_and_returns_default_ice_servers() {
    let ctx = common::test_context().await;
    common::insert_user(&ctx.db, "u1", "alice").await;
    let token = common::auth_token(&ctx.cfg, "u1");

    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(ctx.cfg.clone()))
            .app_data(web::Data::new(ctx.db.clone()))
            .app_data(web::Data::new(ctx.chat_server.clone()))
            .configure(|cfg| stuffchat::app::configure(cfg, false)),
    )
    .await;

    let unauth_req = test::TestRequest::get()
        .uri("/api/call/config")
        .to_request();
    let unauth_resp = test::call_service(&app, unauth_req).await;
    assert_eq!(unauth_resp.status(), 401);

    let req = test::TestRequest::get()
        .uri("/api/call/config")
        .insert_header(("Authorization", format!("Bearer {token}")))
        .to_request();
    let resp = test::call_service(&app, req).await;
    assert_eq!(resp.status(), 200);

    let body: Value = test::read_body_json(resp).await;
    let servers: Vec<IceServerConfig> =
        serde_json::from_value(body["ice_servers"].clone()).expect("parse ice_servers");
    assert_eq!(servers, default_ice_servers());
}

#[actix_web::test]
async fn call_config_returns_custom_turn_servers_when_configured() {
    let mut ctx = common::test_context().await;
    let custom = vec![IceServerConfig {
        urls: vec!["turn:turn.example.org:3478".to_string()],
        username: Some("turn-user".to_string()),
        credential: Some("turn-pass".to_string()),
    }];
    ctx.cfg.ice_servers = custom.clone();

    common::insert_user(&ctx.db, "u1", "alice").await;
    let token = common::auth_token(&ctx.cfg, "u1");

    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(ctx.cfg.clone()))
            .app_data(web::Data::new(ctx.db.clone()))
            .app_data(web::Data::new(ctx.chat_server.clone()))
            .configure(|cfg| stuffchat::app::configure(cfg, false)),
    )
    .await;

    let req = test::TestRequest::get()
        .uri("/api/call/config")
        .insert_header(("Authorization", format!("Bearer {token}")))
        .to_request();
    let resp = test::call_service(&app, req).await;
    assert_eq!(resp.status(), 200);

    let body: Value = test::read_body_json(resp).await;
    let servers: Vec<IceServerConfig> =
        serde_json::from_value(body["ice_servers"].clone()).expect("parse custom ice_servers");
    assert_eq!(servers, custom);
}

#[actix_web::test]
async fn call_signal_and_session_lifecycle_on_chat_server() {
    let server = ChatServer::new(None, None).start();

    server
        .send(JoinVoice {
            channel_id: "voice-1".into(),
            user_id: "alice".into(),
            session_id: "s-alice-1".into(),
        })
        .await
        .expect("join alice 1");
    server
        .send(JoinVoice {
            channel_id: "voice-1".into(),
            user_id: "alice".into(),
            session_id: "s-alice-2".into(),
        })
        .await
        .expect("join alice 2");
    server
        .send(JoinVoice {
            channel_id: "voice-1".into(),
            user_id: "bob".into(),
            session_id: "s-bob-1".into(),
        })
        .await
        .expect("join bob");

    let active = server
        .send(stuffchat::ws::server::GetChannelActiveUsers {
            channel_id: "voice-1".into(),
            include_voice: true,
        })
        .await
        .expect("query active")
        .expect("ok");
    assert!(active.contains(&"alice".to_string()));
    assert!(active.contains(&"bob".to_string()));

    server
        .send(CallSignal {
            channel_id: "voice-1".into(),
            from_user_id: "eve".into(),
            from_session_id: "s-eve".into(),
            to_user_id: "bob".into(),
            to_session_id: Some("s-bob-1".into()),
            data: json!({"generation": 1, "sdp": {"type": "offer", "sdp": "v=0"}}),
        })
        .await
        .expect("non-participant signal handled");

    server
        .send(LeaveVoice {
            channel_id: "voice-1".into(),
            user_id: "alice".into(),
            session_id: "s-alice-1".into(),
        })
        .await
        .expect("leave alice 1");

    let active_after_one_leave = server
        .send(stuffchat::ws::server::GetChannelActiveUsers {
            channel_id: "voice-1".into(),
            include_voice: true,
        })
        .await
        .expect("query active")
        .expect("ok");
    assert!(active_after_one_leave.contains(&"alice".to_string()));
    assert!(active_after_one_leave.contains(&"bob".to_string()));

    server
        .send(LeaveVoice {
            channel_id: "voice-1".into(),
            user_id: "alice".into(),
            session_id: "s-alice-2".into(),
        })
        .await
        .expect("leave alice 2");

    let active_after_both_leave = server
        .send(stuffchat::ws::server::GetChannelActiveUsers {
            channel_id: "voice-1".into(),
            include_voice: true,
        })
        .await
        .expect("query active")
        .expect("ok");
    assert!(!active_after_both_leave.contains(&"alice".to_string()));
    assert!(active_after_both_leave.contains(&"bob".to_string()));
}

#[actix_web::test]
async fn websocket_reauth_session_scoped_leave_and_validated_signaling() {
    let ctx = common::test_context().await;
    common::insert_user(&ctx.db, "alice", "alice").await;
    common::insert_user(&ctx.db, "bob", "bob").await;
    common::insert_user(&ctx.db, "eve", "eve").await;
    common::insert_channel(&ctx.db, "voice-room", "Voice Room", "alice", true).await;
    common::insert_channel(&ctx.db, "text-room", "Text Room", "alice", false).await;
    add_channel_member(&ctx, "voice-room", "bob").await;
    add_channel_member(&ctx, "voice-room", "eve").await;
    add_channel_member(&ctx, "text-room", "bob").await;
    grant_voice_permission(&ctx, "alice").await;
    grant_voice_permission(&ctx, "bob").await;
    grant_voice_permission(&ctx, "eve").await;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");

    let cfg = ctx.cfg.clone();
    let db = ctx.db.clone();
    let chat_server = ctx.chat_server.clone();
    let server = HttpServer::new(move || {
        App::new()
            .app_data(web::Data::new(cfg.clone()))
            .app_data(web::Data::new(db.clone()))
            .app_data(web::Data::new(chat_server.clone()))
            .configure(|c| stuffchat::app::configure(c, false))
    })
    .listen(listener)
    .expect("listen")
    .run();
    let handle = server.handle();
    let server_task = tokio::spawn(server);

    let alice_token = common::auth_token(&ctx.cfg, "alice");
    let bob_token = common::auth_token(&ctx.cfg, "bob");
    let eve_token = common::auth_token(&ctx.cfg, "eve");

    let mut alice_1 = MiniWsClient::connect(addr, &alice_token).await;
    let alice_1_meta = alice_1.recv_type("connection_metadata").await;
    let alice_1_sid = alice_1_meta["session_id"].as_str().unwrap().to_string();

    let mut alice_2 = MiniWsClient::connect(addr, &alice_token).await;
    let alice_2_meta = alice_2.recv_type("connection_metadata").await;
    let alice_2_sid = alice_2_meta["session_id"].as_str().unwrap().to_string();

    let mut bob = MiniWsClient::connect(addr, &bob_token).await;
    let bob_meta = bob.recv_type("connection_metadata").await;
    let bob_sid = bob_meta["session_id"].as_str().unwrap().to_string();

    let mut eve = MiniWsClient::connect(addr, &eve_token).await;
    let _eve_meta = eve.recv_type("connection_metadata").await;

    // 1. In-band WebSocket reauth succeeds for same user and rejects wrong user
    let refreshed_alice_token = common::auth_token(&ctx.cfg, "alice");
    alice_1
        .send_json(json!({"type": "reauth", "token": refreshed_alice_token}))
        .await;
    let reauth_ok = alice_1.recv_type("reauth_ok").await;
    assert!(reauth_ok["expires_at"].as_i64().unwrap_or(0) > 0);

    alice_1
        .send_json(json!({"type": "reauth", "token": bob_token}))
        .await;
    let reauth_err = alice_1.recv_type("reauth_error").await;
    assert_eq!(reauth_err["error"], "unauthorized");

    // 2. Join room + call across two sessions for alice and one for bob
    for client in [&mut alice_1, &mut alice_2, &mut bob, &mut eve] {
        client
            .send_json(json!({"type": "join", "channel_id": "voice-room"}))
            .await;
    }

    alice_1
        .send_json(json!({"type": "join_call", "channel_id": "voice-room"}))
        .await;
    let _ = alice_1.recv_type("room_state").await;

    alice_2
        .send_json(json!({"type": "join_call", "channel_id": "voice-room"}))
        .await;
    let _ = alice_2.recv_type("room_state").await;

    bob.send_json(json!({"type": "join_call", "channel_id": "voice-room"}))
        .await;
    let bob_state = bob.recv_type("room_state").await;
    let voice_users = bob_state["voice_users"].as_array().expect("voice_users");
    assert_eq!(voice_users.len(), 3);

    // 3. Outsider (eve, in channel but NOT in call) cannot send WebRTC signals to bob
    eve.send_json(json!({
        "type": "webrtc_signal",
        "channel_id": "voice-room",
        "to_user_id": "bob",
        "to_session_id": bob_sid,
        "data": {"generation": 1, "sdp": {"type": "offer", "sdp": "v=0"}}
    }))
    .await;
    bob.assert_no_message_of_type("webrtc_signal", Duration::from_millis(150))
        .await;

    // 4. Alice switches text channels while staying in voice-room; signaling still works
    alice_1
        .send_json(json!({"type": "join", "channel_id": "text-room"}))
        .await;
    alice_1
        .send_json(json!({
            "type": "webrtc_signal",
            "channel_id": "voice-room",
            "to_user_id": "bob",
            "to_session_id": bob_sid,
            "data": {"generation": 2, "sdp": {"type": "offer", "sdp": "v=0"}}
        }))
        .await;
    let sig = bob.recv_type("webrtc_signal").await;
    assert_eq!(sig["from_user_id"], "alice");
    assert_eq!(sig["from_session_id"], alice_1_sid);
    assert_eq!(sig["to_session_id"], bob_sid);
    assert_eq!(sig["data"]["generation"], 2);

    // 5. Session-scoped voice_left includes session_id and user_still_in_call
    alice_1
        .send_json(json!({"type": "leave_call", "channel_id": "voice-room"}))
        .await;
    let left_1 = bob.recv_type("voice_left").await;
    assert_eq!(left_1["user_id"], "alice");
    assert_eq!(left_1["session_id"], alice_1_sid);
    assert_eq!(left_1["user_still_in_call"], true);

    alice_2
        .send_json(json!({"type": "leave_call", "channel_id": "voice-room"}))
        .await;
    let left_2 = bob.recv_type("voice_left").await;
    assert_eq!(left_2["user_id"], "alice");
    assert_eq!(left_2["session_id"], alice_2_sid);
    assert_eq!(left_2["user_still_in_call"], false);

    // A leave sent before the join lookup finishes must still take effect.
    alice_1
        .send_json(json!({"type":"leave","channel_id":"text-room"}))
        .await;
    alice_1
        .send_json(json!({"type":"join","channel_id":"text-room"}))
        .await;
    alice_1
        .send_json(json!({"type":"leave","channel_id":"text-room"}))
        .await;
    alice_1
        .send_json(json!({"type":"reauth","token":alice_token}))
        .await;
    alice_1.recv_type("reauth_ok").await;
    let active = ctx
        .chat_server
        .send(stuffchat::ws::server::GetChannelActiveUsers {
            channel_id: "text-room".into(),
            include_voice: false,
        })
        .await
        .unwrap()
        .unwrap();
    assert!(active.is_empty());

    alice_1
        .send_json(json!({"type":"join","channel_id":"text-room"}))
        .await;
    alice_1
        .send_json(json!({"type":"reauth","token":alice_token}))
        .await;
    alice_1.recv_type("reauth_ok").await;
    drop(alice_1);
    let status = || {
        sqlx::query_scalar::<_, String>("SELECT status FROM presence WHERE user_id='alice'")
            .fetch_one(&ctx.db.0)
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let active = ctx
                .chat_server
                .send(stuffchat::ws::server::GetChannelActiveUsers {
                    channel_id: "text-room".into(),
                    include_voice: false,
                })
                .await
                .unwrap()
                .unwrap();
            if !active.contains(&"alice".to_string()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(status().await.unwrap(), "online");
    drop(alice_2);
    tokio::time::timeout(Duration::from_secs(3), async {
        while status().await.unwrap() != "offline" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    handle.stop(false).await;
    let _ = server_task.await;
}
