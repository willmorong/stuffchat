# `stuffchat-bot`

Async Rust client and bot SDK for Stuffchat.

## Features
- Authenticates via `POST /api/auth/login` with automatic JWT refresh and WebSocket `reauth`.
- Typed async REST client (`Client`) for messages, replies, edits, deletes, reactions, file upload/download, channels, users, search, and presence.
- Auto-reconnecting WebSocket runner (`Bot` + `EventHandler` trait, or streaming `Client::connect_ws`) with automatic channel joining, keepalive pings, presence heartbeats, and typing indicators.
- Slash command registration (`Bot::with_commands` / `Client::register_commands`) so users get `/command` autocomplete recommendations in the frontend, plus `Message::parse_command()`.

## Creating a Bot Account
Create a bot account using an admin JWT:

```bash
curl -X POST http://localhost:8080/api/admin/bots \
  -H "Authorization: Bearer <ADMIN_TOKEN>" \
  -H "Content-Type: application/json" \
  -d '{"username":"my-bot","password":"a-strong-password"}'
```

Or toggle **Bot account** on any existing user in the Stuffchat Admin Panel (or via `PATCH /api/admin/users/{id}` with `{"is_bot": true}`).

## Running the Example Bot

```bash
STUFFCHAT_URL=http://127.0.0.1:8080 \
STUFFCHAT_BOT_USER=my-bot \
STUFFCHAT_BOT_PASSWORD=a-strong-password \
cargo run --manifest-path sdk/Cargo.toml --example echo_bot
```
