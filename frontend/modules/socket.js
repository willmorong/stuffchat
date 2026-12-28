import { store } from './store.js';
import { toWsUrl, $, truncateId, playNotificationSound } from './utils.js';
import { refreshTokens } from './api.js';
import { fetchUser } from './users.js';
import { renderMessages, renderMessageItem, isScrolledToBottom, scrollToBottom, updateMessageReactions, fetchChannelCommands } from './messages.js';
import {
    updateCallUI,
    handleSignal,
    reconcileCallPeers,
    handlePeerJoined,
    handlePeerLeft,
    handleCallSessionReset,
    leaveCall
} from './voice.js';
import { renderChannelList, markChannelRead } from './channels.js';
import { sharePlay } from './shareplay.js';
import { activities } from './activities/index.js';

const WS_PING_INTERVAL_MS = 20000;
const WS_PONG_TIMEOUT_MS = 5000;
const ACCESS_TOKEN_REFRESH_LEEWAY_MS = 90000;

let wsPingIntervalId = null;
let wsPongTimeoutId = null;
let wsReconnectTimeoutId = null;
let wsReauthTimeoutId = null;

function decodeJwtPayload(token) {
    const parts = token.split('.');
    if (parts.length < 2) return null;

    try {
        const base64 = parts[1]
            .replace(/-/g, '+')
            .replace(/_/g, '/')
            .padEnd(Math.ceil(parts[1].length / 4) * 4, '=');
        return JSON.parse(atob(base64));
    } catch {
        return null;
    }
}

function accessTokenNeedsRefresh(token) {
    if (!token) return false;

    const payload = decodeJwtPayload(token);
    if (!payload || typeof payload.exp !== 'number') return false;

    return (payload.exp * 1000) - Date.now() <= ACCESS_TOKEN_REFRESH_LEEWAY_MS;
}

function clearWsReauth() {
    if (wsReauthTimeoutId) {
        clearTimeout(wsReauthTimeoutId);
        wsReauthTimeoutId = null;
    }
}

function sendWsReauth(ws) {
    if (!ws || ws.readyState !== WebSocket.OPEN || !store.accessToken) return;
    ws.send(JSON.stringify({ type: 'reauth', token: store.accessToken }));
}

function scheduleWsReauth(ws, token = store.accessToken) {
    clearWsReauth();
    if (!ws || store.ws !== ws || ws.readyState !== WebSocket.OPEN || !token) return;

    const payload = decodeJwtPayload(token);
    if (!payload || typeof payload.exp !== 'number') return;

    const msUntilRefresh = Math.max(5000, (payload.exp * 1000) - Date.now() - ACCESS_TOKEN_REFRESH_LEEWAY_MS);
    wsReauthTimeoutId = setTimeout(async () => {
        wsReauthTimeoutId = null;
        if (store.ws !== ws || ws.readyState !== WebSocket.OPEN) return;
        if (!store.refreshTokenId || !store.refreshToken) return;

        const refreshed = await refreshTokens({ reconnectWs: false });
        if (refreshed && store.ws === ws && ws.readyState === WebSocket.OPEN && store.accessToken) {
            sendWsReauth(ws);
        } else if (store.ws === ws && ws.readyState === WebSocket.OPEN) {
            // Retry shortly if refresh failed transiently
            wsReauthTimeoutId = setTimeout(() => scheduleWsReauth(ws, store.accessToken), 10000);
        }
    }, msUntilRefresh);
}

function clearWsHeartbeat() {
    if (wsPingIntervalId) {
        clearInterval(wsPingIntervalId);
        wsPingIntervalId = null;
    }
    if (wsPongTimeoutId) {
        clearTimeout(wsPongTimeoutId);
        wsPongTimeoutId = null;
    }
}

function markWsPongReceived() {
    if (wsPongTimeoutId) {
        clearTimeout(wsPongTimeoutId);
        wsPongTimeoutId = null;
    }
}

function startWsHeartbeat(ws) {
    clearWsHeartbeat();

    wsPingIntervalId = setInterval(() => {
        if (store.ws !== ws || ws.readyState !== WebSocket.OPEN) {
            clearWsHeartbeat();
            return;
        }

        markWsPongReceived();
        wsPongTimeoutId = setTimeout(() => {
            if (store.ws === ws && ws.readyState === WebSocket.OPEN) {
                console.warn('WebSocket heartbeat timed out, forcing reconnect');
                ws.close();
            }
        }, WS_PONG_TIMEOUT_MS);

        ws.send(JSON.stringify({ type: 'ping' }));
    }, WS_PING_INTERVAL_MS);
}

export async function connectWs(reconnect = false) {
    const url = toWsUrl(store.baseUrl);
    if (!url || !store.accessToken) return;

    if (accessTokenNeedsRefresh(store.accessToken) && store.refreshTokenId && store.refreshToken) {
        const refreshed = await refreshTokens({ reconnectWs: false });
        if (!refreshed || !store.accessToken) return;
    }

    try {
        if (store.ws) {
            if (store.ws.readyState === WebSocket.OPEN) {
                if (reconnect) {
                    sendWsReauth(store.ws);
                }
                return;
            }
            if (store.ws.readyState === WebSocket.CONNECTING) {
                return;
            }
        }
        const ws = new WebSocket(url + '?token=' + encodeURIComponent(store.accessToken));
        store.ws = ws;
        ws.onopen = () => {
            if (wsReconnectTimeoutId) {
                clearTimeout(wsReconnectTimeoutId);
                wsReconnectTimeoutId = null;
            }

            startWsHeartbeat(ws);
            scheduleWsReauth(ws);
        };
        ws.onmessage = (ev) => {
            try {
                const msg = JSON.parse(ev.data);
                handleWsMessage(msg);
            } catch (e) { console.warn('WS parse error', e) }
        };
        ws.onclose = () => {
            clearWsHeartbeat();
            clearWsReauth();
            if (store.ws === ws) {
                activities.reset();
                store.ws = null;
            }

            if (store.accessToken) {
                if (!wsReconnectTimeoutId) {
                    wsReconnectTimeoutId = setTimeout(() => {
                        wsReconnectTimeoutId = null;
                        connectWs(true);
                    }, 2000);
                }
            }
        };
    } catch (e) { console.warn('WS connect error', e.message); }
}

export function handleWsMessage(ev) {
    switch (ev.type) {
        case 'activity_state':
        case 'activity_event':
        case 'activity_result':
            activities.handle(ev);
            break;
        case 'voice_removed':
            if (store.inCall && ev.channel_id === store.callChannelId) leaveCall();
            break;
        case 'message_created': {
            if (!ev.file_url && ev.file_id) {
                ev.file_url = `/files/${ev.file_id}/file`;
            }
            if (ev.user_id && !store.users.has(ev.user_id)) fetchUser(ev.user_id);
            const arr = store.messages.get(ev.channel_id) || [];
            if (!arr.some(m => m.id === ev.id)) {
                arr.push(ev);
                store.messages.set(ev.channel_id, arr);
            }

            // Update channel last_message_at
            const chItem = store.channels.find(c => c.id === ev.channel_id);
            if (chItem) chItem.last_message_at = ev.created_at;

            if (ev.channel_id === store.currentChannelId) {
                const atBottom = isScrolledToBottom();
                $('#messages').appendChild(renderMessageItem(ev));
                if (atBottom) scrollToBottom();

                // Mark read immediately if in channel and visible
                if (!document.hidden) {
                    markChannelRead(ev.channel_id, ev);
                }
            } else {
                renderChannelList();
            }

            // Show notification if message is unread (different channel OR document hidden)
            const shouldNotify = ev.channel_id !== store.currentChannelId || document.hidden;
            if (shouldNotify && Notification.permission === 'granted' && chItem && ev.user_id !== store.user.id) {
                const n = new Notification(`${store.users.get(ev.user_id)?.username || 'Someone'} (#${chItem.name})`, {
                    body: `${ev.content || 'Sent a file'}`,
                    icon: '/img/favicon.png'
                });
                n.onclick = () => { window.focus(); };
                playNotificationSound('message');
            }
            break;
        }
        case 'message_edited': {
            const arr = store.messages.get(ev.channel_id) || [];
            const m = arr.find(x => x.id === ev.id);
            if (m) { m.content = ev.content; m.edited_at = ev.edited_at; }
            if (ev.channel_id === store.currentChannelId) renderMessages(ev.channel_id);
            break;
        }
        case 'message_deleted': {
            const arr = store.messages.get(ev.channel_id) || [];
            const idx = arr.findIndex(x => x.id === ev.id);
            if (idx >= 0) { arr.splice(idx, 1); }
            if (ev.channel_id === store.currentChannelId) renderMessages(ev.channel_id);
            break;
        }
        case 'reaction_updated': {
            const arr = store.messages.get(ev.channel_id) || [];
            const m = arr.find(x => x.id === ev.message_id);
            if (m) m.reactions = ev.reactions;
            if (ev.channel_id === store.currentChannelId) {
                updateMessageReactions(ev.message_id, ev.reactions);
            }
            break;
        }
        case 'chat_message': {
            if (ev.channel_id === store.currentChannelId) {
                const pseudo = {
                    id: 'ephemeral-' + Math.random().toString(36).slice(2),
                    channel_id: ev.channel_id,
                    user_id: ev.user_id,
                    content: '[ephemeral] ' + ev.content,
                    created_at: new Date().toISOString()
                };
                const atBottom = isScrolledToBottom();
                $('#messages').appendChild(renderMessageItem(pseudo));
                if (atBottom) scrollToBottom();
            }
            break;
        }
        case 'typing': {
            if (ev.channel_id !== store.currentChannelId) break;
            if (ev.started) {
                store.typingUsers.add(ev.user_id);
                updateTypingIndicator();
                if (store.typingTimers.has(ev.user_id)) clearTimeout(store.typingTimers.get(ev.user_id));
                store.typingTimers.set(ev.user_id, setTimeout(() => {
                    store.typingUsers.delete(ev.user_id);
                    updateTypingIndicator();
                }, 3000));
            } else {
                store.typingUsers.delete(ev.user_id);
                updateTypingIndicator();
            }
            break;
        }
        case 'pong':
            markWsPongReceived();
            break;
        case 'reauth_ok':
            if (store.ws) scheduleWsReauth(store.ws, store.accessToken);
            break;
        case 'reauth_error':
            console.warn('WebSocket reauth failed:', ev.error);
            if (store.ws && store.ws.readyState === WebSocket.OPEN) {
                store.ws.close();
            }
            break;
        case 'connection_metadata': {
            const prevSessionId = store.sessionId;
            store.sessionId = ev.session_id;
            console.log('Session ID:', store.sessionId);
            // Calculate clock offset for SharePlay sync
            if (ev.server_time) {
                const serverTime = new Date(ev.server_time).getTime();
                const clientTime = Date.now();
                store.timeOffset = serverTime - clientTime;
                console.log('Clock offset:', store.timeOffset, 'ms (positive = server ahead)');
            }

            if (store.ws && store.ws.readyState === WebSocket.OPEN) {
                if (store.currentChannelId) {
                    store.ws.send(JSON.stringify({ type: 'join', channel_id: store.currentChannelId }));
                }
                if (store.callChannelId && store.callChannelId !== store.currentChannelId) {
                    store.ws.send(JSON.stringify({ type: 'join', channel_id: store.callChannelId }));
                }
                if (store.inCall && store.callChannelId) {
                    if (prevSessionId && prevSessionId !== store.sessionId) {
                        handleCallSessionReset();
                    }
                    activities.beginJoin(store.callChannelId);
                    store.ws.send(JSON.stringify({ type: 'join_call', channel_id: store.callChannelId }));
                }
            }
            break;
        }
        case 'room_state': {
            const chanId = ev.channel_id || store.currentChannelId;
            // Room state contains pairs of [user_id, session_id]
            const users = new Set();
            (ev.voice_users || []).forEach(([uid, sid]) => {
                users.add(`${uid}:${sid}`);
            });
            store.voiceUsers.set(chanId, users);
            updateCallUI();
            if (store.inCall && chanId === store.callChannelId) {
                reconcileCallPeers(chanId);
            }
            break;
        }
        case 'shareplay_state': {
            if (ev.channel_id === store.callChannelId) {
                sharePlay.sync(ev.state, ev.channel_id);

                const active = ev.state.status === 'playing' || ev.state.queue.length > 0;
                $('#btnSharePlay').classList.toggle('active-rainbow', active);
                $('#btnSharePlay').innerHTML = active
                    ? '<i class="bi bi-collection-play-fill"></i>'
                    : '<i class="bi bi-collection-play"></i>';
            }
            break;
        }
        case 'voice_joined': {
            if (!store.voiceUsers.has(ev.channel_id)) store.voiceUsers.set(ev.channel_id, new Set());
            const compositeid = `${ev.user_id}:${ev.session_id}`;
            const users = store.voiceUsers.get(ev.channel_id);
            const alreadyKnown = users.has(compositeid);
            users.add(compositeid);
            updateCallUI();
            if (store.inCall && ev.channel_id === store.callChannelId && ev.user_id !== store.user.id) {
                handlePeerJoined(ev.user_id, ev.session_id);
            }
            if (!alreadyKnown && store.inCall && ev.channel_id === store.callChannelId) {
                playNotificationSound('join');
            }

            break;
        }
        case 'voice_left': {
            if (store.voiceUsers.has(ev.channel_id)) {
                const users = store.voiceUsers.get(ev.channel_id);
                if (ev.session_id) {
                    const cid = `${ev.user_id}:${ev.session_id}`;
                    users.delete(cid);
                    if (ev.channel_id === store.callChannelId) {
                        handlePeerLeft(ev.user_id, ev.session_id);
                    }
                } else {
                    for (const cid of Array.from(users)) {
                        if (cid.startsWith(ev.user_id + ':')) {
                            users.delete(cid);
                            const sid = cid.split(':')[1];
                            if (ev.channel_id === store.callChannelId) {
                                handlePeerLeft(ev.user_id, sid);
                            }
                        }
                    }
                }
            }
            updateCallUI();
            if (store.inCall && ev.channel_id === store.callChannelId && !ev.user_still_in_call) {
                playNotificationSound('leave');
            }

            break;
        }
        case 'webrtc_signal': {
            if (ev.channel_id !== store.callChannelId) break;
            if (!store.inCall) break;
            if (ev.from_user_id === store.user.id && ev.from_session_id === store.sessionId) break;

            // If it's targeted at us, or untargeted (legacy/broadcast)
            if (!ev.to_session_id || ev.to_session_id === store.sessionId) {
                handleSignal(ev.from_user_id, ev.from_session_id, ev.data);
            }
            break;
        }
        case 'shareplay_update': {
            if (ev.channel_id === store.callChannelId) {
                sharePlay.sync(ev.state, ev.channel_id);
                if (ev.state.status === 'playing' || ev.state.queue.length > 0) {
                    $('#btnSharePlay').classList.toggle('active-rainbow', true);
                    $('#btnSharePlay').innerHTML = '<i class="bi bi-collection-play-fill"></i>';
                } else {
                    $('#btnSharePlay').classList.toggle('active-rainbow', false);
                    $('#btnSharePlay').innerHTML = '<i class="bi bi-collection-play"></i>';
                }
            }
            break;
        }
        case 'user_updated': {
            // Force fetch updated user data (this re-renders messages if in current channel)
            fetchUser(ev.user_id, true);
            // If it's the current user, refresh sidebar "me" section
            if (ev.user_id === store.user?.id) {
                import('./users.js').then(m => m.loadMe());
            }
            // Refresh members modal if it happens to be open
            import('./presence.js').then(m => m.refreshMembersModalIfOpen());
            break;
        }
        case 'bot_commands_updated': {
            if (store.currentChannelId) {
                fetchChannelCommands(store.currentChannelId);
            }
            break;
        }
        default: break;
    }
}

export function updateTypingIndicator() {
    const elTip = $('#typingIndicator');
    if (store.typingUsers.size) {
        const sample = [...store.typingUsers][0];
        let name = '';
        if (sample === store.user?.id) {
            name = store.user?.username || 'You';
        } else {
            const u = store.users.get(sample);
            name = u?.username || truncateId(sample);
        }
        elTip.textContent = (store.typingUsers.size > 1) ? 'Several people are typing…' : (name + ' is typing…');
        elTip.style.display = '';
    } else {
        elTip.style.display = 'none';
    }
}

export function sendTyping(started) {
    if (store.ws && store.ws.readyState === 1 && store.currentChannelId) {
        store.ws.send(JSON.stringify({ type: 'typing', channel_id: store.currentChannelId, started }));
    }
}
