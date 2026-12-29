mod auth;
mod config;
mod discord;
mod formatting;
mod models;
mod state;

use anyhow::Context;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use config::Config;
use discord::{
    BridgeEventHandler, DiscordError, OutgoingMessage, SerenityDiscordClient, SharedDiscordClient,
};
use env_logger::Env;
use models::BridgeEvent;
use serenity::model::id::ChannelId;
use serenity::prelude::GatewayIntents;
use state::CallStateTracker;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

const MAX_EVENT_BODY_BYTES: usize = 64 * 1024;

#[derive(Clone)]
struct AppState {
    bridge_key: Arc<String>,
    discord: SharedDiscordClient,
    call_state: Arc<Mutex<CallStateTracker>>,
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    env_logger::Builder::from_env(Env::default().default_filter_or("info")).init();

    if let Err(err) = run().await {
        eprintln!("{err:#}");
        return Err(std::io::Error::other(err.to_string()));
    }

    Ok(())
}

async fn run() -> anyhow::Result<()> {
    let config = Config::load()?;
    let channel_id = ChannelId::new(config.discord_channel_id_u64()?);

    let mut discord_client =
        serenity::Client::builder(&config.discord_token, GatewayIntents::empty())
            .event_handler(BridgeEventHandler)
            .await
            .context("failed to build Discord client")?;

    let discord: SharedDiscordClient = Arc::new(SerenityDiscordClient::new(
        Arc::clone(&discord_client.http),
        channel_id,
    ));

    let state = AppState {
        bridge_key: Arc::new(config.bridge_key.clone()),
        discord,
        call_state: Arc::new(Mutex::new(CallStateTracker::new())),
    };

    let listener = TcpListener::bind(&config.listen)
        .await
        .with_context(|| format!("failed to bind {}", config.listen))?;
    let app = build_router(state);

    log::info!(
        "Bridge API listening on http://{}/events (Discord channel {})",
        config.listen,
        channel_id
    );

    let shard_manager = Arc::clone(&discord_client.shard_manager);

    tokio::select! {
        result = axum::serve(listener, app) => {
            shard_manager.shutdown_all().await;
            result.context("HTTP server exited with error")?;
        }
        result = discord_client.start() => {
            result.context("Discord client exited with error")?;
        }
        _ = tokio::signal::ctrl_c() => {
            log::info!("Shutting down bridge");
            shard_manager.shutdown_all().await;
        }
    }

    Ok(())
}

fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(healthcheck))
        .route("/events", post(receive_event))
        .layer(DefaultBodyLimit::max(MAX_EVENT_BODY_BYTES))
        .with_state(state)
}

async fn healthcheck() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "ok": true }))
}

async fn receive_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    if let Err(err) = auth::verify_headers(&headers, &state.bridge_key) {
        log::warn!("rejected bridge event request: {err}");
        return (StatusCode::UNAUTHORIZED, err.to_string()).into_response();
    }

    let event: BridgeEvent = match serde_json::from_slice(body.as_ref()) {
        Ok(event) => event,
        Err(err) => {
            log::warn!("rejected bridge event with invalid payload: {err}");
            return (
                StatusCode::BAD_REQUEST,
                format!("invalid event payload: {err}"),
            )
                .into_response();
        }
    };

    match dispatch_event(&state, &event).await {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(err) => {
            log::error!("failed to deliver bridge event to Discord: {err}");
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": err.to_string() })),
            )
                .into_response()
        }
    }
}

async fn dispatch_event(state: &AppState, event: &BridgeEvent) -> Result<(), DiscordError> {
    let mut tracker = state.call_state.lock().await;
    let plan = tracker.plan_event(event);

    for content in plan.messages {
        state
            .discord
            .send_message(&OutgoingMessage { content })
            .await?;
    }

    tracker.commit(plan.transition);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::Request;
    use std::collections::VecDeque;
    use std::sync::Mutex as StdMutex;
    use tower::ServiceExt;

    struct FakeDiscordClient {
        sent: StdMutex<Vec<String>>,
        outcomes: StdMutex<VecDeque<Result<(), DiscordError>>>,
    }

    impl FakeDiscordClient {
        fn succeeding() -> Self {
            Self {
                sent: StdMutex::new(Vec::new()),
                outcomes: StdMutex::new(VecDeque::new()),
            }
        }

        fn with_outcomes(outcomes: Vec<Result<(), DiscordError>>) -> Self {
            Self {
                sent: StdMutex::new(Vec::new()),
                outcomes: StdMutex::new(outcomes.into()),
            }
        }

        fn sent_messages(&self) -> Vec<String> {
            self.sent.lock().expect("lock").clone()
        }
    }

    #[async_trait]
    impl discord::DiscordClient for FakeDiscordClient {
        async fn send_message(&self, message: &OutgoingMessage) -> Result<(), DiscordError> {
            let outcome = self.outcomes.lock().expect("lock").pop_front().unwrap_or(Ok(()));
            if outcome.is_ok() {
                self.sent.lock().expect("lock").push(message.content.clone());
            }
            outcome
        }
    }

    fn test_router(discord: Arc<FakeDiscordClient>) -> Router {
        build_router(AppState {
            bridge_key: Arc::new("secret".to_string()),
            discord,
            call_state: Arc::new(Mutex::new(CallStateTracker::new())),
        })
    }

    #[tokio::test]
    async fn healthcheck_returns_ok() {
        let app = test_router(Arc::new(FakeDiscordClient::succeeding()));
        let req = Request::builder()
            .uri("/health")
            .body(Body::empty())
            .expect("request");
        let resp = app.oneshot(req).await.expect("response");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn events_endpoint_requires_authorization() {
        let app = test_router(Arc::new(FakeDiscordClient::succeeding()));
        let req = Request::builder()
            .method("POST")
            .uri("/events")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"type":"call_joined"}"#))
            .expect("request");
        let resp = app.oneshot(req).await.expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn events_endpoint_rejects_invalid_json() {
        let app = test_router(Arc::new(FakeDiscordClient::succeeding()));
        let req = Request::builder()
            .method("POST")
            .uri("/events")
            .header("authorization", "Bearer secret")
            .body(Body::from("not-json"))
            .expect("request");
        let resp = app.oneshot(req).await.expect("response");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn events_endpoint_dispatches_join_and_leave_and_handles_retry() {
        let discord = Arc::new(FakeDiscordClient::with_outcomes(vec![
            Ok(()),
            Err(DiscordError::Upstream("500 internal error".to_string())),
            Ok(()),
            Ok(()),
        ]));
        let app = test_router(discord.clone());

        let join_body = serde_json::json!({
            "type": "call_joined",
            "user": { "id": "user-1", "username": "alice" },
            "channel": { "id": "channel-1", "name": "main" }
        })
        .to_string();
        let leave_body = serde_json::json!({
            "type": "call_left",
            "user": { "id": "user-1", "username": "alice" },
            "channel": { "id": "channel-1", "name": "main" }
        })
        .to_string();

        let join_req = Request::builder()
            .method("POST")
            .uri("/events")
            .header("authorization", "Bearer secret")
            .header("content-type", "application/json")
            .body(Body::from(join_body))
            .expect("join req");
        let join_resp = app.clone().oneshot(join_req).await.expect("join resp");
        assert_eq!(join_resp.status(), StatusCode::OK);

        // First leave attempt fails upstream -> 502, state NOT mutated
        let failed_leave_req = Request::builder()
            .method("POST")
            .uri("/events")
            .header("authorization", "Bearer secret")
            .header("content-type", "application/json")
            .body(Body::from(leave_body.clone()))
            .expect("failed leave req");
        let failed_leave_resp = app
            .clone()
            .oneshot(failed_leave_req)
            .await
            .expect("failed leave resp");
        assert_eq!(failed_leave_resp.status(), StatusCode::BAD_GATEWAY);

        // Retry succeeds -> both leave and call-ended messages are delivered
        let retry_leave_req = Request::builder()
            .method("POST")
            .uri("/events")
            .header("authorization", "Bearer secret")
            .header("content-type", "application/json")
            .body(Body::from(leave_body))
            .expect("retry leave req");
        let retry_leave_resp = app.oneshot(retry_leave_req).await.expect("retry leave resp");
        assert_eq!(retry_leave_resp.status(), StatusCode::OK);

        assert_eq!(
            discord.sent_messages(),
            vec![
                "alice has joined call in #main",
                "alice has left call in #main",
                "Call in #main has ended",
            ]
        );
    }
}
