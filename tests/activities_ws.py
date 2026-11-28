"""Real-socket Activities smoke test: cargo build && python tests/activities_ws.py.

Requires the optional Python `websockets` package. All server state is isolated in
an automatically removed temporary directory; no workspace configuration is read.
"""
import asyncio
import base64
import hashlib
import hmac
import json
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import time
import uuid
import urllib.request

import websockets


SECRET = "activities-smoke-test-only-secret"


def token(user):
    def encode(value):
        return base64.urlsafe_b64encode(json.dumps(value).encode()).rstrip(b"=")
    body = encode({"alg": "HS256", "typ": "JWT"}) + b"." + encode({"sub": user, "exp": int(time.time()) + 600})
    signature = base64.urlsafe_b64encode(hmac.new(SECRET.encode(), body, hashlib.sha256).digest()).rstrip(b"=")
    return (body + b"." + signature).decode()


async def send(ws, kind, **fields):
    await ws.send(json.dumps({"type": kind, **fields}))


async def receive(ws, kind=None):
    async with asyncio.timeout(3):
        while True:
            value = json.loads(await ws.recv())
            if kind is None or value["type"] == kind:
                return value


async def activity(ws):
    async with asyncio.timeout(3):
        while True:
            value = await receive(ws)
            if value["type"].startswith("activity_"):
                return value


async def no_activity(ws):
    try:
        async with asyncio.timeout(0.15):
            while True:
                value = json.loads(await ws.recv())
                assert not value["type"].startswith("activity_"), value
    except TimeoutError:
        pass


async def exercise(port):
    url = f"ws://127.0.0.1:{port}/ws?token="
    sockets = []
    async def connect(user, room_exists=True):
        ws = await websockets.connect(url + token(user))
        sockets.append(ws)
        await receive(ws, "connection_metadata")
        await send(ws, "join", channel_id="room")
        if room_exists:
            await receive(ws, "room_state")
        return ws

    async def command(ws, snapshot, op, data, expected_change=None):
        request = str(uuid.uuid4())
        fields = dict(channel_id="room", call_id=snapshot["call_id"], request_id=request, op=op, data=data)
        if snapshot["active"] is not None:
            fields["activity_id"] = snapshot["active"]["activity_id"]
        await send(ws, "activity_command", **fields)
        if expected_change:
            change = await activity(ws)
            assert change["type"] == expected_change, change
        else:
            change = None
        result = await activity(ws)
        assert result["type"] == "activity_result" and result["request_id"] == request, result
        return change, result

    try:
        first = await connect("drawer", room_exists=False)
        await send(first, "join_call", channel_id="room")
        initial = await activity(first)
        assert initial["active"] is None and initial["joined"] is True
        # Same authenticated user, different socket: membership must be session scoped.
        second = await connect("drawer")
        outsider = await connect("reader")
        active, result = await command(first, initial, "start", {"kind": "paint", "config": {}}, "activity_state")
        assert result["ok"]
        await no_activity(second)
        await no_activity(outsider)
        for ws in (second, outsider):
            _, rejection = await command(ws, active, "paint.clear", {})
            assert rejection["error"]["code"] == "not_in_call", rejection

        await send(second, "join_call", channel_id="room")
        joined = await activity(second)
        assert joined["joined"] is True
        assert joined["active"] == active["active"] and joined["call_id"] == active["call_id"]
        stroke = dict(stroke_id=str(uuid.uuid4()), chunk_index=0, color="#123abc", width=2, points=[[1, 2]], done=False)
        delta, result = await command(first, active, "paint.stroke", stroke, "activity_event")
        assert result["ok"] and delta["base_revision"] == active["active"]["revision"]
        assert await activity(second) == delta
        await no_activity(outsider)
        await first.close()
        finalized = await activity(second)
        assert finalized["active"]["state"]["strokes"][0]["done"] is True
        assert finalized["active"]["revision"] == delta["revision"] + 1

        # Reconnect while another session keeps the call alive receives retained state.
        reconnected = await connect("drawer")
        await send(reconnected, "join_call", channel_id="room")
        restored = await activity(reconnected)
        assert restored["joined"] is True and restored["active"] == finalized["active"]
        cleared, result = await command(second, finalized, "paint.clear", {}, "activity_state")
        assert result["ok"] and cleared["active"]["state"]["strokes"] == []
        assert (await activity(reconnected))["active"] == cleared["active"]
        await second.close()
        await reconnected.close()
        # The observer's room snapshot establishes that both disconnects were processed.
        await send(outsider, "join", channel_id="room")
        room = await receive(outsider, "room_state")
        assert not room["voice_users"], room
        await send(outsider, "join_call", channel_id="room")
        fresh = await activity(outsider)
        assert fresh["joined"] is True
        assert fresh["active"] is None and fresh["call_id"] != initial["call_id"]
        _, rejection = await command(outsider, active, "paint.clear", {})
        assert rejection["error"]["code"] == "stale_call", rejection
        # Membership removal through the public API triggers live call permission cleanup.
        remaining = await connect("drawer")
        await send(remaining, "join_call", channel_id="room")
        assert (await activity(remaining))["joined"] is True
        current, result = await command(outsider, fresh, "start", {"kind": "paint", "config": {}}, "activity_state")
        assert result["ok"]
        assert (await activity(remaining))["active"] == current["active"]
        request = urllib.request.Request(
            f"http://127.0.0.1:{port}/api/channels/room/leave",
            method="POST", headers={"Authorization": "Bearer " + token("reader")},
        )
        with urllib.request.urlopen(request, timeout=3) as response:
            assert response.status == 200
        assert (await receive(outsider, "voice_removed"))["channel_id"] == "room"
        _, result = await command(remaining, current, "paint.clear", {}, "activity_state")
        assert result["ok"]
        await no_activity(outsider)
        _, rejection = await command(outsider, current, "paint.clear", {})
        assert rejection["error"]["code"] == "forbidden", rejection
        await send(outsider, "join_call", channel_id="room")
        assert (await receive(outsider, "voice_removed"))["channel_id"] == "room"
        await no_activity(outsider)
        print("PASS: socket ordering, session authorization, outsider isolation, stroke echo, late join, reconnect, clear, disconnect, fresh-call identity and permission removal")
    finally:
        await asyncio.gather(*(ws.close() for ws in sockets))


def main():
    binary = Path(__file__).resolve().parents[1] / "target/debug/stuffchat"
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    with tempfile.TemporaryDirectory(prefix="stuffchat-activities-ws-") as tmp:
        root = Path(tmp)
        root.joinpath("config.toml").write_text(f'''listen = "127.0.0.1:{port}"
database_path = "test.sqlite3"
uploads_dir = "uploads"
jwt_secret = "{SECRET}"
allowed_origins = []
max_upload_size = 1048576
presence_timeout_secs = 60
invite_only = false
bridge_enabled = false
push_relay_enabled = false
push_relay_timeout_secs = 10
''')
        with root.joinpath("server.log").open("w+") as log:
            process = subprocess.Popen([str(binary)], cwd=root, stdout=log, stderr=log)
            try:
                for _ in range(100):
                    if process.poll() is not None:
                        raise RuntimeError("test server exited")
                    try:
                        with socket.create_connection(("127.0.0.1", port), timeout=0.1):
                            break
                    except OSError:
                        time.sleep(0.05)
                else:
                    raise RuntimeError("test server did not start")
                with sqlite3.connect(root / "test.sqlite3") as db:
                    now = "2026-01-01T00:00:00Z"
                    for user in ("drawer", "reader"):
                        db.execute("INSERT INTO users(id,username,email,password_hash,created_at,updated_at) VALUES(?,?,?,'unused',?,?)", (user, user, user + "@example.com", now, now))
                    db.execute("INSERT INTO channels(id,name,is_voice,is_private,created_by,created_at) VALUES('room','room',1,0,'drawer',?)", (now,))
                    db.execute("INSERT INTO roles(id,name,permissions,created_at) VALUES('smoke-role','smoke-role',32,?)", (now,))
                    for user in ("drawer", "reader"):
                        db.execute("INSERT INTO channel_members(channel_id,user_id,can_read,can_write,can_manage) VALUES('room',?,1,1,0)", (user,))
                        db.execute("INSERT INTO user_roles(user_id,role_id) VALUES(?,'smoke-role')", (user,))
                asyncio.run(exercise(port))
            except BaseException:
                log.seek(0)
                print(log.read())
                raise
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
