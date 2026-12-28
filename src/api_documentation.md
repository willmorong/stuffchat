# Stuffchat API Documentation
## Overview
Stuffchat is a real-time chat application with voice calls and SharePlay (music sharing) capabilities. The backend is written in Rust (Actix Web) and uses WebSocket for real-time events.

The proposed [Activities API and modular design](../docs/activities.md) covers call-scoped Paint, Pong, and shared SNES experiences. It is a draft, not part of the implemented API below.

## Authentication
Authentication is token-based (JWT).
### Endpoints
- **Register**
    - `POST /api/auth/register`
    - Body: `{ "username": "...", "password": "...", "email": "..." (opt), "invite_code": "..." (opt) }`
    - Response: `{ "access_token": "...", "refresh_token": "...", "user_id": "...", "refresh_token_id": "..." }`
- **Login**
    - `POST /api/auth/login`
    - Body: `{ "username_or_email": "...", "password": "..." }`
    - Response: Same as Register.
- **Refresh Token**
    - `POST /api/auth/refresh`
    - Body: `{ "refresh_token_id": "...", "refresh_token": "..." }`
    - Response: Same as Register (new tokens).
- **Logout**
    - `POST /api/auth/logout`
    - Body: `{ "refresh_token_id": "..." }`
    - Headers: `Authorization: Bearer <access_token>`
## HTTP API
All endpoints below require `Authorization: Bearer <access_token>` header.

## Permissions and Roles
- Stuffchat now uses capability-based authorization for protected actions.
- Roles contribute a permission bitmask. A user’s effective permissions are the bitwise OR of all role `permissions`.
- Admin checks are currently permission-based (no hard-coded role-name checks).
- Channel ownership is handled separately: channel creators can manage their channels even without global manage permission.

### Common capabilities
- `PERM_ADMIN_ALL = 1`: full admin access (`/api/admin/*`).
- `PERM_MANAGE_CHANNELS = 2`: can edit/delete channels and change membership.
- `PERM_POST_MESSAGES = 4`: can post messages by API and WS.
- `PERM_UPLOAD_FILES = 8`: can upload files.
- `PERM_CREATE_CHANNELS = 16`: can create channels.
- `PERM_JOIN_VOICE = 32`: can join voice channels and perform SharePlay actions.
- `PERM_INVITE_USERS = 64`: can create invites.
- `PERM_MANAGE_EMOJIS = 128`: can create and delete custom emojis.

### First-time setup behavior
- On startup, the server seeds default roles and assigns unassigned users a role:
  - `admin` role is ensured to include `PERM_ADMIN_ALL`.
  - `member` role is ensured to include baseline utility permissions.
  - Users without roles are assigned `member`.
- Running with `--admin <identifier>` applies/ensures the `admin` role and grants it to the matching user (`id`, `username`, or `email`), enabling admin access.
### Users
- `GET /api/users`: List all users (public info, includes `is_bot`).
- `GET /api/users/me`: Get current user profile (includes `is_bot` and roles).
- `PATCH /api/users/me`: Update profile. Body: `{ "username": "...", "email": "..." }`
- `PUT /api/users/me/password`: Change password. Body: `{ "current_password": "...", "new_password": "..." }`
- `PUT /api/users/me/avatar`: Upload avatar (multipart form data).
- `GET /api/users/{id}`: Get user by ID (includes `is_bot`).
- `GET /api/users/{id}/avatar`: Get user avatar (redirects to file).

## Admin
- `GET /api/admin/users`: List all users with roles and `is_bot` (`PERM_ADMIN_ALL`).
- `POST /api/admin/bots`: Create a bot account with `is_bot = true`, joining public channels and assigning the `member` role (bypasses `invite_only`). Body: `{ "username": "...", "password": "...", "email": "..." (opt) }` (`PERM_ADMIN_ALL`).
- `PATCH /api/admin/users/{id}`: Update user username, email, and/or `is_bot`. Body: `{ "username": "...", "email": "...", "is_bot": bool }` (`PERM_ADMIN_ALL`).
- `PUT /api/admin/users/{id}/password`: Set user password. Body: `{ "new_password": "..." }` (`PERM_ADMIN_ALL`).
- `PUT /api/admin/users/{id}/avatar`: Upload avatar for user (multipart form data) (`PERM_ADMIN_ALL`).
- `PUT /api/admin/users/{id}/roles`: Replace user roles. Body: `{ "role_ids": ["..."] }` (`PERM_ADMIN_ALL`).
- `GET /api/admin/logs`: List recent admin log entries. Query: `?limit=100` (optional, max 200) (`PERM_ADMIN_ALL`).
- `GET /api/admin/roles`: List roles (`PERM_ADMIN_ALL`).
- `POST /api/admin/roles`: Create role. Body: `{ "name": "...", "permissions": 0 }` (`PERM_ADMIN_ALL`).
- `DELETE /api/admin/roles/{id}`: Delete role (`PERM_ADMIN_ALL`).
### Channels
- `GET /api/channels`: List channels user is a member of.
- `POST /api/channels`: Create channel. Body: `{ "name": "...", "is_voice": bool, "is_private": bool, "members": [...] (opt, for private) } (`PERM_CREATE_CHANNELS`).
- `GET /api/channels/unread`: Get unread state for all channels.
- `PATCH /api/channels/{id}`: Edit channel. Body: `{ "name": "...", "is_voice": bool, "is_private": bool }`. Requires channel manager rights: channel owner, or `PERM_ADMIN_ALL`, or `PERM_MANAGE_CHANNELS`.
- `DELETE /api/channels/{id}`: Delete channel. Requires channel manager rights: channel owner, or `PERM_ADMIN_ALL`, or `PERM_MANAGE_CHANNELS`.
- `POST /api/channels/{id}/read`: Mark message as read. Body: `{ "message_id": "..." }`
- `POST /api/channels/{id}/notified`: Mark message as notified. Body: `{ "message_id": "..." }`
- `GET /api/channels/{id}/ownership`: Check if user owns channel.
- `POST /api/channels/{id}/join`: Join a public channel.
- `POST /api/channels/{id}/leave`: Leave a channel.
- `GET /api/channels/{id}/members`: List channel members.
- `POST /api/channels/{id}/members`: Add/remove members. Body: `{ "add": [...], "remove": [...] }`. Requires channel manager rights: channel owner, or `PERM_ADMIN_ALL`, or `PERM_MANAGE_CHANNELS`.
- `GET /api/channels/{id}/commands`: List slash commands registered by bots in this channel.
### Bot Commands
- `PUT /api/bots/commands`: Replace the authenticated bot's registered slash commands (requires `is_bot = true`). Body: `{ "commands": [{ "name": "help", "description": "...", "usage": "<arg>" (opt) }] }`. Broadcasts `bot_commands_updated`.
- `GET /api/bots/commands`: List all registered bot commands.
### Messages
- `GET /api/channels/{id}/messages`: List messages. Query: `?before=<message_id>&limit=50`.
- `POST /api/channels/{id}/messages` requires `PERM_POST_MESSAGES` and channel `can_write`. Supply `content`, `file_id`, or both. The optional fields are `replying_to` and `client_message_id`. Reuse the same `client_message_id` UUID and original body on retries for the same user and channel to receive the existing ID without another broadcast. A different body returns 409.
- `GET /api/messages/search`: Search messages across readable channels. Query: `?q=<query>&tz=<offset>&limit=25&cursor=<token>` (cursor optional, `tz` required for date-only modifiers).
- `GET /api/messages/{id}`: Get message by ID.
- `GET /api/messages/{id}/context`: Load a window of messages around a specific message. Query: `?before=30&after=20`.
- `GET /api/messages/{id}/preview`: Get an optimized image attachment preview, preserving aspect ratio and animation. May return AVIF, PNG, or the original image when conversion fails or does not reduce size. Generated previews fit within 800x800.
- `PATCH /api/messages/{id}`: Edit message. Body: `{ "content": "..." }`
- `DELETE /api/messages/{id}`: Delete message.
- `POST /api/messages/{id}/flag`: Flag a message for admin review. Creates an admin log entry containing the message text snapshot at flag time, the message sender, and the flagging user.
### Files
- `POST /api/files`: Upload file. Content-Type: `multipart/form-data`. Returns `{ "file_id": "..." }` (`PERM_UPLOAD_FILES`).
- `GET /files/{id}/{filename}`: Download/view file. No auth required for this specific route (handled by signed URL or public access implication usually, but code shows standard GET).
### Invites
- `POST /api/invites`: Create invite code (`PERM_INVITE_USERS`).
- `GET /api/invites`: List invites created by current user.
### Presence
- `POST /api/presence/heartbeat`: Update status. Body: `{ "status": "online" | "away" | "dnd" | "invisible" | "offline" }`
- `GET /api/presence/users`: Get presence. Query: `?ids=uid1,uid2...`
### Push
- `GET /api/push/capabilities`: Returns push availability and supported platforms.
- `PUT /api/push/devices/current`: Register or update the current authenticated device. Body: `{ "installation_id": "...", "platform": "ios", "push_token": "...", "environment": "development" | "production", "message_notifications": true, "call_notifications": true }`
- `DELETE /api/push/devices/current`: Delete the current authenticated device registration. Body: `{ "installation_id": "..." }`
### Reactions
- `PUT /api/messages/{id}/reactions/{emoji}`: Toggle a reaction (adds if not present, removes if present). Emoji is URL-encoded.
- `GET /api/messages/{id}/reactions`: List grouped reactions for a message.
### Emojis
- `GET /api/emojis`: List all custom emojis.
- `POST /api/emojis`: Upload a custom emoji. Content-Type: `multipart/form-data` (fields: `name`, `file`) (`PERM_MANAGE_EMOJIS`).
- `DELETE /api/emojis/{name}`: Delete a custom emoji by name (`PERM_MANAGE_EMOJIS`).
- `GET /api/emojis/{name}/image`: Get emoji image (PNG).
### SharePlay (HTTP)
- `GET /api/shareplay/{channel_id}/current`: Get current song ID.
- `GET /api/shareplay/song/{song_id}`: Stream song audio.
### Bridge
Bridge delivery is disabled unless `bridge_enabled = true` and `bridge_url` is set in `config.toml`.

Authentication uses:
- `Authorization: Bearer <bridge_secret>`

The server stores the bridge secret in `./bridge_secret`, generating it on startup when needed.

Stuffchat does not expose bridge HTTP endpoints. Instead it POSTs each bridge event to the configured `bridge_url` as JSON:

```json
{
  "type": "call_joined",
  "occurred_at": "2026-03-03T12:34:56Z",
  "user": {
    "id": "string",
    "username": "string?"
  },
  "channel": {
    "id": "string",
    "name": "string?",
    "is_voice": true
  }
}
```

Supported event types are `call_joined` and `call_left`.
## Response Structures
All timestamps are ISO 8601 strings (e.g. `"2026-02-12T23:36:16Z"`). All IDs are UUID v4 strings. Fields marked with `?` are nullable/optional (may be `null` or absent).
### Authentication
Returned by `POST /api/auth/register`, `/login`, `/refresh`:
```json
{
  "access_token": "string",
  "refresh_token": "string",
  "refresh_token_id": "string",
  "user_id": "string"
}
```
`POST /api/auth/logout` returns `200 OK` with an empty body.
### Users
**`GET /api/users`** — Array of public user objects:
```json
[
  {
    "id": "string",
    "username": "string",
    "avatar_file_id": "string?"
  }
]
```
**`GET /api/users/{id}`** — Single public user object (same shape as above).

**`GET /api/users/me`** — Full profile of the authenticated user (includes email and roles):
```json
{
  "id": "string",
  "username": "string",
  "email": "string?",
  "avatar_file_id": "string?",
  "created_at": "timestamp",
  "updated_at": "timestamp",
  "roles": [
    { "id": "string", "name": "string" }
  ]
}
```
**`PATCH /api/users/me`** — Returns the updated full profile (same shape as `GET /api/users/me`).

**`PUT /api/users/me/password`** — Returns `200 OK` with an empty body.

**`PUT /api/users/me/avatar`** — Returns:
```json
{ "avatar_file_id": "string" }
```
**`GET /api/users/{id}/avatar`** — Returns `302 Found` redirect to `/files/{file_id}/{filename}`.
### Channels
**`GET /api/channels`** — Array of channels the user is a member of:
```json
[
  {
    "id": "string",
    "name": "string",
    "is_voice": false,
    "is_private": false,
    "is_owner": true,
    "last_message_at": "timestamp?"
  }
]
```
**`POST /api/channels`** — Returns:
```json
{ "id": "string" }
```
**`GET /api/channels/unread`** — Array of unread state objects:
```json
[
  {
    "channel_id": "string",
    "last_read_message_id": "string?",
    "last_read_at": "timestamp?"
  }
]
```
**`GET /api/channels/{id}/members`** — Array of member objects:
```json
[
  {
    "user_id": "string",
    "can_read": true,
    "can_write": true,
    "can_manage": false
  }
]
```
**`GET /api/channels/{id}/ownership`** — Returns:
```json
{ "is_owner": true }
```
**`PATCH /api/channels/{id}`**, **`DELETE /api/channels/{id}`**, **`POST /api/channels/{id}/join`**, **`POST /api/channels/{id}/leave`**, **`POST /api/channels/{id}/read`**, **`POST /api/channels/{id}/notified`**, **`POST /api/channels/{id}/members`** — Return `200 OK` with an empty body.
### Push
**`GET /api/push/capabilities`** — Returns:
```json
{
  "enabled": true,
  "provider": "relay",
  "message_notifications": true,
  "call_notifications": true,
  "ios": { "enabled": true },
  "android": { "enabled": false }
}
```
**`PUT /api/push/devices/current`**, **`DELETE /api/push/devices/current`** — Return `200 OK` with an empty body.
### Messages
**`GET /api/channels/{id}/messages`** — Array of message objects (newest first):
```json
[
  {
    "id": "string",
    "channel_id": "string",
    "user_id": "string",
    "content": "string?",
    "file_url": "string?",
    "filename": "string?",
    "file_size": 12345,
    "created_at": "timestamp",
    "edited_at": "timestamp?",
    "replying_to": "string?",
    "reactions": [
      {
        "emoji": "👍",
        "users": ["user_id_1", "user_id_2"],
        "count": 2
      }
    ]
  }
]
```
> `file_url`, `filename`, and `file_size` are present only when the message has an attachment. `file_url` is a path in the form `/files/{file_id}/{original_name}`.

**`POST /api/channels/{id}/messages`** — Returns:
```json
{ "id": "string" }
```
**`GET /api/messages/search`** — Returns search hits:
```json
{
  "results": [
    {
      "id": "string",
      "channel_id": "string",
      "channel_name": "string",
      "user_id": "string",
      "username": "string",
      "content_preview": "string",
      "has_attachment": true,
      "created_at": "timestamp",
      "replying_to": "string?"
    }
  ],
  "next_cursor": "string?"
}
```
> Search supports modifiers: `from:username`, `before:date|timestamp`, `after:date|timestamp`, `in:channel`, and `has:attachment`.  
> Date-only modifiers (like `before:2026-02-01`) require `tz` and use the client's local midnight boundary.  
> `tz` is a UTC offset string such as `-08:00`.  
> Results are always restricted to channels where the caller has `can_read = 1`.

**`GET /api/messages/{id}/context`** — Returns:
```json
{
  "channel_id": "string",
  "anchor_message_id": "string",
  "messages": [
    {
      "id": "string",
      "channel_id": "string",
      "user_id": "string",
      "content": "string?",
      "file_url": "string?",
      "filename": "string?",
      "file_size": 12345,
      "created_at": "timestamp",
      "edited_at": "timestamp?",
      "replying_to": "string?",
      "reactions": []
    }
  ]
}
```

**`GET /api/messages/{id}/preview`** - Returns an image for readable messages with PNG/JPEG/GIF/WebP/AVIF/BMP/TIFF/ICO attachments (plus HEIF/JPEG XL still images when the installed FFmpeg supports them). Generated derivatives fit within 800x800 and preserve animation. The response may be AVIF, PNG, or the original when smaller or conversion fails; use its `Content-Type`. Returns `404` for unsupported/no attachments and `403` for denied channel access, including conditional requests. Uses `Cache-Control: private, no-cache`, ETag and Last-Modified.

Message payloads (including live events) include nullable `file_mime` and `preview_url`. Clients should use `preview_url` for inline display and `file_url` for opening/downloading the untouched attachment, regardless of filename extension.

Animation processing allows up to 36,000 frames, 20 minutes of playback, and 100 billion cumulative source pixels, with two-hour budgets for frame preparation and AVIF encoding. Individual frames retain the 32-megapixel / 8192-pixel dimension limits. Resized frames are staged on temporary disk; long conversions can keep upload or preview requests open, so reverse-proxy timeouts may need adjustment. Existing `.original` fallback markers must be removed to retry previously rejected uploads.

Attachment previews are cached directly in `uploads/thumbnails/` as `{file_id}-preview.avif` or `{file_id}-preview.png`. A `{file_id}-preview.original` marker records when the original should be served. Legacy caches are ignored and regenerated on demand.

**Avatar files:** `/files/{avatar_file_id}/avatar?size=64|128|256` serves a cached cropped AVIF variant (falling back to the main avatar if processing fails). `?original=true` downloads the source with its original filename/MIME, or the existing avatar for legacy uploads without a source. `/api/users/me` includes `avatar_has_original`. New avatar originals and display files are committed together.

**Emoji images:** `/emojis/{name}/image` may return `image/avif` or `image/png`, with ETag/Last-Modified and `Cache-Control: public, no-cache`. Animated uploads retain animation; original emoji uploads are not stored. Existing PNG emojis remain supported.

**`PATCH /api/messages/{id}`**, **`DELETE /api/messages/{id}`**, **`POST /api/messages/{id}/flag`** — Return `200 OK` with an empty body.
### Reactions
**`PUT /api/messages/{id}/reactions/{emoji}`** — Returns updated reactions for the message:
```json
{
  "reactions": [
    { "emoji": "👍", "users": ["user_id_1"], "count": 1 }
  ]
}
```
**`GET /api/messages/{id}/reactions`** — Returns the reactions array directly:
```json
[
  { "emoji": "👍", "users": ["user_id_1"], "count": 1 }
]
```
### Files
**`POST /api/files`** — Returns:
```json
{ "file_id": "string" }
```
**`GET /files/{id}/{filename}`** — Returns the file content with appropriate `Content-Type` and `Content-Disposition: inline` headers.
### Invites
**`POST /api/invites`** and **`GET /api/invites`** — Returns (array for list, single object for create):
```json
{
  "code": "string",
  "created_by": "string",
  "joined_user_id": "string?",
  "joined_username": "string?",
  "created_at": "timestamp"
}
```
### Presence
**`POST /api/presence/heartbeat`** — Returns `200 OK` with an empty body.

**`GET /api/presence/users`** — Array of presence objects:
```json
[
  {
    "user_id": "string",
    "status": "online",
    "last_heartbeat": "timestamp"
  }
]
```
> `status` is one of: `"online"`, `"away"`, `"dnd"`, `"invisible"`, `"offline"`. It is computed server-side — a user is reported as `"offline"` if their last heartbeat is older than 60 seconds, regardless of their requested status.
### Emojis
**`GET /api/emojis`** — Array of custom emoji objects:
```json
[
  {
    "name": "string",
    "created_at": "string",
    "created_by": "string"
  }
]
```
**`POST /api/emojis`** — Returns:
```json
{ "status": "ok", "name": "string" }
```
**`DELETE /api/emojis/{name}`** — Returns `204 No Content`.

**`GET /api/emojis/{name}/image`** — Returns the image bytes with `Content-Type: image/png`.
### Admin
**`GET /api/admin/users`** — Array of admin user objects with roles:
```json
[
  {
    "id": "string",
    "username": "string",
    "email": "string?",
    "avatar_file_id": "string?",
    "created_at": "timestamp",
    "updated_at": "timestamp",
    "roles": [
      { "id": "string", "name": "string" }
    ]
  }
]
```
**`GET /api/admin/roles`** — Array of role objects:
```json
[
  {
    "id": "string",
    "name": "string",
    "permissions": 0,
    "created_at": "timestamp"
  }
]
```
**`GET /api/admin/logs`** — Array of recent admin log entries:
```json
[
  {
    "id": "string",
    "actor": {
      "id": "string",
      "username": "string"
    },
    "action_type": "user.updated",
    "action_info": {
      "target_user_id": "string",
      "changes": {
        "username": "string"
      }
    },
    "created_at": "timestamp"
  }
]
```
**`POST /api/admin/roles`** — Returns the created role (same shape as a single role above).

**`PATCH /api/admin/users/{id}`** — Returns the updated admin user object (same shape as `GET /api/admin/users` element).

**`PUT /api/admin/users/{id}/password`**, **`PUT /api/admin/users/{id}/avatar`**, **`PUT /api/admin/users/{id}/roles`**, **`DELETE /api/admin/roles/{id}`** — Return `200 OK` with an empty body.
### SharePlay (HTTP)
**`GET /api/shareplay/{channel_id}/current`** — Returns current song ID or `null`.

**`GET /api/shareplay/song/{song_id}`** — Streams audio content.
## WebSocket Protocol
**Endpoint**: `/ws?token=<access_token>`
### Client -> Server Events
Sent as JSON strings.
| Type | Payload | Description |
|------|---------|-------------|
| [join](file:///home/will/stuffchat/src/routes/channels.rs#332-354) | `{ "channel_id": "..." }` | Subscribe to channel events |
| [leave](file:///home/will/stuffchat/src/routes/channels.rs#355-368) | `{ "channel_id": "..." }` | Unsubscribe from channel events |
| `chat_message` | `{ "channel_id": "...", "content": "..." }` | Send a chat message; requires `can_write` membership and `PERM_POST_MESSAGES`. |
| `typing` | `{ "channel_id": "...", "started": bool }` | Send typing indicator |
| `join_call` | `{ "channel_id": "..." }` | Join voice channel; requires `can_read` membership and `PERM_JOIN_VOICE`. |
| `leave_call` | `{ "channel_id": "..." }` | Leave voice channel |
| `webrtc_signal` | `{ "channel_id": "...", "to_user_id": "...", "data": {...} }` | Send WebRTC signal |
| `shareplay_action` | `{ "channel_id": "...", "action_type": "...", "data": "..." }` | Control SharePlay; requires same permission gate as join_call. |
| `ping` | `null` | Keepalive |
**SharePlay Actions**:
- [add](file:///home/will/stuffchat/src/shareplay.rs#49-68): data = URL
- [play](file:///home/will/stuffchat/src/shareplay.rs#101-108), [pause](file:///home/will/stuffchat/src/shareplay.rs#109-121), [next](file:///home/will/stuffchat/src/shareplay.rs#129-170), [prev](file:///home/will/stuffchat/src/shareplay.rs#171-192), [toggle_repeat](file:///home/will/stuffchat/src/shareplay.rs#203-210): data = null
- [seek](file:///home/will/stuffchat/src/shareplay.rs#122-128): data = timestamp string
- [track](file:///home/will/stuffchat/src/shareplay.rs#193-202): data = index string
- [remove](file:///home/will/stuffchat/src/shareplay.rs#211-259): data = index string
### Server -> Client Events
| Type | Payload | Description |
|------|---------|-------------|
| `connection_metadata` | `{ "session_id": "...", "server_time": "..." }` | Sent on connection |
| `message_created` | `{ "id": "...", "channel_id": "...", "user_id": "...", "content": "...", "file_url": "...", "created_at": "...", "replying_to": "..." }` | New message |
| `message_edited` | `{ "id": "...", "channel_id": "...", "content": "...", "edited_at": "..." }` | Message edited |
| `message_deleted` | `{ "id": "...", "channel_id": "...", "deleted_at": "..." }` | Message deleted |
| `typing` | `{ "channel_id": "...", "user_id": "...", "started": bool }` | User typing status |
| `room_state` | `{ "channel_id": "...", "voice_users": [["uid", "sid"], ...] }` | Initial voice users |
| `voice_joined` | `{ "channel_id": "...", "user_id": "...", "session_id": "..." }` | User joined voice |
| `voice_left` | `{ "channel_id": "...", "user_id": "..." }` | User left voice |
| `webrtc_signal` | `{ "channel_id": "...", "from_user_id": "...", "data": ... }` | Incoming WebRTC signal |
| `shareplay_state` | `{ "channel_id": "...", "state": {...} }` | Initial SharePlay state |
| `shareplay_update` | `{ "channel_id": "...", "state": {...} }` | SharePlay state changed |
| `shareplay_cleared` | `{ "channel_id": "..." }` | SharePlay stopped |
| `pong` | `null` | Response to ping |
## SharePlay State Object
```json
{
  "queue": [
    {
      "id": "...",
      "url": "...",
      "title": "...",
      "duration_seconds": 123,
      "download_status": "grabbing" | "downloading" | "ready" | "error"
    }
  ],
  "current_index": 0, // or null
  "status": "playing" | "paused",
  "start_time": "...", // timestamp if playing, for sync
  "current_position_secs": 0.0,
  "repeat_mode": "Off" | "One" | "All"
}
