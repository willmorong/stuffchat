use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use stuffchat_bot::{Bot, BotCommand, BotConfig, Client, Context, EventHandler, Message, async_trait};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify};
use tokio_tungstenite::tungstenite::Message as WsMessage;

fn fake_jwt(sub: &str, exp: i64) -> String {
    let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(format!(r#"{{"sub":"{sub}","exp":{exp}}}"#));
    format!("{header}.{payload}.sig")
}

#[derive(Default)]
struct ServerState {
    refresh_count: AtomicUsize,
    posted_messages: Mutex<Vec<serde_json::Value>>,
    registered_commands: Mutex<Vec<serde_json::Value>>,
    ws_joined: Mutex<Vec<String>>,
}

async fn start_mock_server(state: Arc<ServerState>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let exp = chrono::Utc::now().timestamp() + 3600;
    let token1 = fake_jwt("bot-1", exp);
    let token2 = fake_jwt("bot-1", exp + 3600);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let state = Arc::clone(&state);
            let token1 = token1.clone();
            let token2 = token2.clone();
            tokio::spawn(async move {
                let mut peek_buf = [0u8; 4096];
                let n = match socket.peek(&mut peek_buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let head = String::from_utf8_lossy(&peek_buf[..n]);

                if head.starts_with("GET /ws") {
                    let ws = tokio_tungstenite::accept_async(socket)
                        .await
                        .expect("ws accept");
                    let (mut write, mut read) = ws.split();

                    write
                        .send(WsMessage::Text(
                            json!({
                                "type": "connection_metadata",
                                "session_id": "sess-1",
                                "server_time": "2026-01-01T00:00:00Z"
                            })
                            .to_string(),
                        ))
                        .await
                        .expect("send metadata");

                    // Wait for auto-join of channel c-1
                    while let Some(Ok(WsMessage::Text(txt))) = read.next().await {
                        let v: serde_json::Value = serde_json::from_str(&txt).unwrap_or_default();
                        if v["type"] == "join" {
                            if let Some(cid) = v["channel_id"].as_str() {
                                state.ws_joined.lock().await.push(cid.to_string());
                            }
                            // Send a self message (should be ignored) and a user message
                            write
                                .send(WsMessage::Text(
                                    json!({
                                        "type": "message_created",
                                        "id": "m-self",
                                        "channel_id": "c-1",
                                        "user_id": "bot-1",
                                        "content": "!ping",
                                        "created_at": "2026-01-01T00:00:01Z"
                                    })
                                    .to_string(),
                                ))
                                .await
                                .expect("send self msg");
                            write
                                .send(WsMessage::Text(
                                    json!({
                                        "type": "message_created",
                                        "id": "m-user",
                                        "channel_id": "c-1",
                                        "user_id": "human-1",
                                        "content": "!ping",
                                        "created_at": "2026-01-01T00:00:02Z"
                                    })
                                    .to_string(),
                                ))
                                .await
                                .expect("send user msg");
                            break;
                        }
                    }

                    // Keep socket open briefly while bot replies
                    while let Some(Ok(_)) = read.next().await {}
                    return;
                }

                // Minimal HTTP/1.1 request reader
                let mut raw = Vec::new();
                let mut chunk = [0u8; 2048];
                let header_end;
                loop {
                    let read_n = socket.read(&mut chunk).await.unwrap_or(0);
                    if read_n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&chunk[..read_n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = pos + 4;
                        break;
                    }
                }
                let header_str = String::from_utf8_lossy(&raw[..header_end]).to_string();
                let content_len: usize = header_str
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.eq_ignore_ascii_case("content-length") {
                            v.trim().parse().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
                while raw.len() < header_end + content_len {
                    let read_n = socket.read(&mut chunk).await.unwrap_or(0);
                    if read_n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..read_n]);
                }

                let body_bytes = &raw[header_end..];
                let first_line = header_str.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                let auth_header = header_str
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                    .unwrap_or("");

                let (status, resp_body) = match (method, path) {
                    ("POST", "/api/auth/login") => (
                        "200 OK",
                        json!({
                            "access_token": token1,
                            "refresh_token_id": "rt-1",
                            "refresh_token": "secret-1",
                            "user_id": "bot-1"
                        })
                        .to_string(),
                    ),
                    ("POST", "/api/auth/refresh") => {
                        state.refresh_count.fetch_add(1, Ordering::SeqCst);
                        (
                            "200 OK",
                            json!({
                                "access_token": token2,
                                "refresh_token_id": "rt-2",
                                "refresh_token": "secret-2",
                                "user_id": "bot-1"
                            })
                            .to_string(),
                        )
                    }
                    ("GET", "/api/users/me") => {
                        // Force a 401 on the first token to verify automatic refresh + retry
                        if auth_header.contains(&token1) {
                            ("401 Unauthorized", json!({"error": "expired"}).to_string())
                        } else {
                            (
                                "200 OK",
                                json!({
                                    "id": "bot-1",
                                    "username": "echo-bot",
                                    "email": null,
                                    "avatar_file_id": null,
                                    "avatar_has_original": false,
                                    "is_bot": true,
                                    "created_at": "2026-01-01T00:00:00Z",
                                    "updated_at": "2026-01-01T00:00:00Z",
                                    "permissions": 4,
                                    "roles": []
                                })
                                .to_string(),
                            )
                        }
                    }
                    ("GET", "/api/channels") => (
                        "200 OK",
                        json!([{
                            "id": "c-1",
                            "name": "general",
                            "is_voice": false,
                            "is_private": false,
                            "is_owner": false,
                            "last_message_at": null
                        }])
                        .to_string(),
                    ),
                    ("POST", "/api/channels/c-1/messages") => {
                        let parsed: serde_json::Value =
                            serde_json::from_slice(body_bytes).unwrap_or_default();
                        state.posted_messages.lock().await.push(parsed);
                        ("200 OK", json!({ "id": "m-reply-1" }).to_string())
                    }
                    ("PUT", "/api/bots/commands") => {
                        let parsed: serde_json::Value =
                            serde_json::from_slice(body_bytes).unwrap_or_default();
                        let cmds = parsed["commands"].as_array().cloned().unwrap_or_default();
                        *state.registered_commands.lock().await = cmds.clone();
                        ("200 OK", json!({ "commands": cmds }).to_string())
                    }
                    ("POST", "/api/presence/heartbeat") => ("200 OK", "{}".to_string()),
                    _ => ("404 Not Found", json!({"error": "not found"}).to_string()),
                };

                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });

    format!("http://{addr}")
}

struct TestHandler {
    done: Arc<Notify>,
    received_ids: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl EventHandler for TestHandler {
    async fn on_message(&self, ctx: &Context, msg: Message) {
        self.received_ids.lock().await.push(msg.id.clone());
        if msg.content.as_deref() == Some("!ping") {
            ctx.reply(&msg, "**pong**").await.expect("reply");
            self.done.notify_one();
        }
    }
}

#[tokio::test]
async fn client_refreshes_on_401_and_bot_auto_joins_and_replies() {
    let state = Arc::new(ServerState::default());
    let base_url = start_mock_server(Arc::clone(&state)).await;

    let client = Client::login(&base_url, "echo-bot", "password123")
        .await
        .expect("login");

    // Triggers 401 on token1 -> transparent refresh -> retries with token2
    let me = client.me().await.expect("me after refresh");
    assert_eq!(me.username, "echo-bot");
    assert!(me.is_bot);
    assert_eq!(state.refresh_count.load(Ordering::SeqCst), 1);

    let done = Arc::new(Notify::new());
    let received_ids = Arc::new(Mutex::new(Vec::new()));
    let handler = TestHandler {
        done: Arc::clone(&done),
        received_ids: Arc::clone(&received_ids),
    };

    Bot::new(client)
        .with_config(BotConfig::default())
        .with_commands(vec![
            BotCommand::new("help", "Show help"),
            BotCommand::new("model", "Switch model").with_usage("<name>"),
        ])
        .run_until(handler, async {
            tokio::time::timeout(std::time::Duration::from_secs(5), done.notified())
                .await
                .expect("bot should receive and reply before timeout");
        })
        .await
        .expect("bot run");

    let registered = state.registered_commands.lock().await;
    assert_eq!(registered.len(), 2);
    assert_eq!(registered[0]["name"], "help");
    assert_eq!(registered[1]["name"], "model");
    assert_eq!(registered[1]["usage"], "<name>");
    drop(registered);

    assert_eq!(*state.ws_joined.lock().await, vec!["c-1".to_string()]);
    // Self message m-self was ignored; only m-user was dispatched
    assert_eq!(*received_ids.lock().await, vec!["m-user".to_string()]);

    let posted = state.posted_messages.lock().await;
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0]["content"], "**pong**");
    assert_eq!(posted[0]["replying_to"], "m-user");
    assert!(posted[0]["client_message_id"].as_str().is_some());
}
