import { store } from './store.js';
import { apiBlobFetch, apiFetch } from './api.js';

window.addEventListener('DOMContentLoaded', () => {
    const btnCancelReply = $('#btnCancelReply');
    if (btnCancelReply) {
        btnCancelReply.addEventListener('click', () => {
            hideReplyPreview();
        });
    }
});
import { connectWs } from './socket.js';
import { $, el, absFileUrl, buildFileUrl, setIf, truncateId, presenceClass, localizeDate, replaceEmojisAndLinkify, isEmojiOnly, formatFileSize } from './utils.js';
import { prefetchUsers } from './users.js';
import { buildEmojiUrl } from './emojis.js';

// Common unicode emojis for the reaction picker
const REACTION_EMOJIS = [
    '👍', '👎', '😂', '❤️', '🔥', '😮', '😢', '😡',
    '🎉', '👀', '🙏', '💯', '✅', '❌', '⭐', '🤔',
    '😭', '🥳', '💀', '🫡', '👏', '💪', '🤣', '😍',
];

export function enableComposer(enabled) {
    const input = $('#msgInput');
    const btn = $('#btnSend');
    if (input) input.disabled = !enabled;
    if (btn) btn.disabled = !enabled;
}

export function isScrolledToBottom() {
    const wrap = $('#messages');
    return wrap.scrollHeight - wrap.scrollTop - wrap.clientHeight < 100;
}

export function scrollToBottom() {
    const wrap = $('#messages');
    wrap.scrollTop = wrap.scrollHeight;
}

function addLoadOlderButton() {
    const wrap = $('#messages');
    // Ensure we don't have duplicates? The previous logic cleared innerHTML then added it.
    // If we call this, we should append it probably, or prepend?
    // In original code: $('#messages').appendChild(btn); (Called in renderMessages/selectChannel after clearing).
    // It says "Load older" so it should be at the TOP?
    // Original code: `$('#messages').appendChild(btn);`. Wait.
    // CSS might handle order (flex-direction: column-reverse? No).
    // If it's "Load older", it usually goes at the top.
    // Let's check original logic.
    /*
    function renderMessages(channelId) {
        ...
        wrap.innerHTML = '';
        addLoadOlderButton();
        arr.forEach(msg => { wrap.appendChild(renderMessageItem(msg)); });
    }
    */
    // So it's the first child.
    const btn = el('div', { class: 'load-older', id: 'loadOlder', onclick: () => loadOlder() }, [
        el('i', { class: 'bi bi-chevron-up' }), ' Load older'
    ]);
    wrap.appendChild(btn);
}

export async function loadOlder() {
    const chan = store.currentChannelId;
    const arr = store.messages.get(chan) || [];
    const before = arr.length ? arr[0].id : null;
    await fetchMessagesPage(chan, before);
}

async function jumpToMessageContext(channelId, messageId) {
    try {
        const ctx = await apiFetch(`/api/messages/${encodeURIComponent(messageId)}/context?before=30&after=20`);
        const contextMessages = Array.isArray(ctx?.messages) ? ctx.messages : [];
        store.messages.set(channelId, contextMessages);
        store.oldestMessageId.set(channelId, contextMessages.length ? contextMessages[0].id : null);
        renderMessages(channelId);
        addJumpToLatestButton();

        const target = document.querySelector(`.msg[data-msg-id="${messageId}"]`);
        if (target) {
            target.scrollIntoView({ block: 'center', behavior: 'smooth' });
            target.classList.add('search-target');
            setTimeout(() => target.classList.remove('search-target'), 2200);
        }
    } catch (e) {
        console.warn('Failed to load message context', e);
    }
}

function addJumpToLatestButton() {
    const wrap = $('#messages');
    // Remove existing jump button if present
    const existing = wrap.querySelector('#jumpToLatest');
    if (existing) existing.remove();

    const btn = el('div', {
        class: 'load-older', id: 'jumpToLatest',
        style: 'position:sticky; bottom:0; z-index:10;',
        onclick: async () => {
            const chan = store.currentChannelId;
            store.messages.set(chan, []);
            store.oldestMessageId.set(chan, null);
            await fetchMessagesPage(chan);
            scrollToBottom();
        }
    }, [
        el('i', { class: 'bi bi-chevron-down' }), ' Jump to latest'
    ]);
    wrap.appendChild(btn);
}

function renderAttachment(message) {
    const box = el('div', { class: 'attachment' }, []);
    const url = message.file_url
        ? absFileUrl(message.file_url)
        : buildFileUrl(message.file_id, 'file');

    // If we have metadata, use it
    const filename = message.filename || 'attachment';
    const size = message.file_size !== undefined ? message.file_size : null;
    let ext = (filename.split('.').pop() || '').toLowerCase();
    // If no filename from server, try to guess from URL
    if (ext === 'attachment' || !ext) {
        ext = (url.split('?')[0].split('.').pop() || '').toLowerCase();
    }

    const clearBox = () => {
        while (box.firstChild) box.removeChild(box.firstChild);
    };

    const renderFileCard = () => {
        clearBox();
        const sizeStr = size !== null ? formatFileSize(size) : '';
        const info = el('div', { class: 'file-info' }, [
            el('div', { class: 'file-name' }, filename),
            sizeStr ? el('div', { class: 'file-size' }, sizeStr) : null
        ]);
        const icon = el('i', { class: 'bi bi-file-earmark-arrow-down file-icon' });

        // We'll use a flex container for the card
        const card = el('a', {
            href: url,
            target: '_blank',
            rel: 'noopener noreferrer',
            class: 'file-card'
        }, [icon, info]);

        box.replaceChildren(card);
    };

    // If it's clearly not media, just show the card immediately.
    // Use a known list of media extensions.
    const imageExts = ['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'svg', 'avif', 'heic', 'heif', 'tiff', 'tif', 'ico', 'jfif', 'jxl'];
    const videoExts = ['mp4', 'webm', 'ogv', 'mov', 'm4v', 'avi', 'wmv', 'mkv'];
    const audioExts = ['mp3', 'wav', 'ogg', 'm4a', 'aac', 'flac', 'opus'];

    const isImage = imageExts.includes(ext);
    const isVideo = videoExts.includes(ext);
    const isAudio = audioExts.includes(ext);
    const isMedia = isImage || isVideo || isAudio;
    const previewPath = message.id && ['png', 'jpg', 'jpeg'].includes(ext)
        ? `/api/messages/${encodeURIComponent(message.id)}/preview`
        : null;

    // If we have filename and it's not media, render card immediately.
    if (message.filename && !isMedia) {
        renderFileCard();
        return box;
    }

    const showLink = () => {
        renderFileCard();
    };

    const tryImage = () =>
        new Promise((resolve, reject) => {
            const img = new Image();
            let settled = false;
            let objectUrl = null;
            let triedOriginal = false;
            const fail = () => {
                if (settled) return;
                settled = true;
                if (objectUrl) URL.revokeObjectURL(objectUrl);
                reject();
            };
            img.alt = filename;
            img.onload = () => {
                if (settled) return;
                settled = true;
                const ph = box.querySelector('.attachment-placeholder');
                if (ph) ph.remove();
                resolve(img);
            };
            img.onerror = () => {
                if (previewPath && objectUrl && !triedOriginal) {
                    URL.revokeObjectURL(objectUrl);
                    objectUrl = null;
                    triedOriginal = true;
                    img.src = url;
                    return;
                }
                fail();
            };
            if (previewPath) {
                apiBlobFetch(previewPath)
                    .then((blob) => {
                        if (settled) return;
                        objectUrl = URL.createObjectURL(blob);
                        img.src = objectUrl;
                        setTimeout(() => {
                            if (objectUrl) URL.revokeObjectURL(objectUrl);
                        }, 60000);
                    })
                    .catch(() => {
                        if (!settled) img.src = url;
                    });
            } else {
                img.src = url;
            }
            setTimeout(fail, 10000);
        });

    const createMedia = (tag) => new Promise((resolve, reject) => {
        const m = el(tag, { src: url, controls: true, preload: 'metadata' });
        const onOK = () => { cleanup(); resolve(m); };
        const onErr = () => { cleanup(); reject(); };
        const cleanup = () => {
            m.removeEventListener('loadedmetadata', onOK);
            m.removeEventListener('canplay', onOK);
            m.removeEventListener('error', onErr);
        };
        m.addEventListener('loadedmetadata', onOK, { once: true });
        m.addEventListener('canplay', onOK, { once: true });
        m.addEventListener('error', onErr, { once: true });
        try { m.load(); } catch { }

        // Timeout for media too
        setTimeout(() => { cleanup(); reject(); }, 5000);
    });
    const tryVideo = () => createMedia('video');
    const tryAudio = () => createMedia('audio');

    const tryInOrder = (fns) =>
        fns.reduce((p, fn) => p.catch(() => fn()), Promise.reject());

    const handleByType = (ct) => {
        if (!ct) {
            // No type hint, just try based on extension or fallback
            if (isImage) return tryImage();
            if (isVideo) return tryVideo();
            if (isAudio) return tryAudio();
            // If unknown extension and no CT, try standard order or just show link?
            // "Download attachment" logic was a fallback.
            // If we already know it's likely not media, we shouldn't be here (handled above).
            return tryInOrder([tryImage, tryVideo, tryAudio]);
        }
        if (ct.startsWith('image/')) return tryImage();
        if (ct.startsWith('video/')) return tryInOrder([tryVideo, tryAudio, tryImage]);
        if (ct.startsWith('audio/')) return tryInOrder([tryAudio, tryVideo, tryImage]);
        return tryInOrder([tryImage, tryVideo, tryAudio]);
    };

    // If we think it's media, try to load it.
    // We can skip the HEAD request if we trust the extension, 
    // BUT the HEAD request is useful for Content-Type if extension is missing/wrong.
    // To speed up: if extension is strong indicator, try that first?
    // The original code did HEAD request first.

    // Optimization: If we have an extension, try that specific media loader FIRST before doing HEAD.
    // If that fails, then maybe fallback or show link.
    // This avoids the HEAD request latency for valid images/videos.

    let promise;
    if (isImage) {
        promise = tryImage();
        const placeholder = el('div', { class: 'attachment-placeholder' });
        box.appendChild(placeholder);
    }
    else if (isVideo) promise = tryVideo();
    else if (isAudio) promise = tryAudio();
    else {
        // No clear extension match, do HEAD to find out mime
        promise = fetch(url, { method: 'HEAD' })
            .then((res) => {
                if (!res.ok) throw new Error('HEAD failed');
                return handleByType((res.headers.get('Content-Type') || '').toLowerCase());
            });
    }

    promise
        .then((node) => {
            clearBox();
            if (node && node.tagName === 'IMG') {
                const wrapper = el('div', { class: 'attachment-img-wrapper' }, node);
                wrapper.onclick = (e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    openImagePreview(url, filename);
                };
                box.appendChild(wrapper);
            } else {
                box.appendChild(node);
            }
        })
        .catch(() => {
            // Fallback if media load failed (e.g. 404 or corrupted) or if it wasn't media
            showLink();
        });

    return box;
}

function openImagePreview(url, filename) {
    const overlay = $('#imagePreview');
    if (!overlay) return;

    overlay.innerHTML = '';
    const img = el('img', { src: url, alt: filename });
    overlay.appendChild(img);

    const saveLink = el('a', {
        href: '#',
        class: 'image-preview-save',
        onclick: (e) => {
            e.preventDefault();
            e.stopPropagation();
            fetch(url)
                .then(res => res.blob())
                .then(blob => {
                    const blobUrl = URL.createObjectURL(blob);
                    const a = document.createElement('a');
                    a.href = blobUrl;
                    a.download = filename;
                    document.body.appendChild(a);
                    a.click();
                    document.body.removeChild(a);
                    URL.revokeObjectURL(blobUrl);
                })
                .catch(() => {
                    // Fallback: open in new tab if fetch fails
                    window.open(url, '_blank');
                });
        }
    }, [
        el('i', { class: 'bi bi-download' }),
        ' Save image'
    ]);
    overlay.appendChild(saveLink);

    overlay.classList.remove('hidden');

    overlay.onclick = () => {
        overlay.classList.add('hidden');
        overlay.innerHTML = '';
    };
}

export function showReplyPreview(message) {
    store.pendingReplyTo = message;
    const preview = $('#replyPreview');
    const nameEl = $('#replyPreviewName');
    const textEl = $('#replyPreviewText');
    const input = $('#msgInput');

    if (!preview) return;

    let username = 'Unknown';
    if (message.user_id === store.user?.id) {
        username = store.user?.username || 'You';
    } else {
        const user = store.users.get(message.user_id);
        if (user) username = user.username;
    }

    nameEl.textContent = `Replying to ${username}`;

    // Create a plain text preview
    let previewText = message.content || '';
    if (message.file_id || message.file_url) {
        previewText = previewText ? `[Attachment] ${previewText}` : '[Attachment]';
    }
    textEl.textContent = previewText;

    preview.classList.remove('hidden');

    if (input) input.focus();
}

export function hideReplyPreview() {
    store.pendingReplyTo = null;
    const preview = $('#replyPreview');
    if (preview) preview.classList.add('hidden');
}

export function renderMessageItem(m) {
    const own = (m.user_id === (store.user && store.user.id));
    const avatar = el('div', { class: 'avatar' });
    const user = own ? store.user : store.users.get(m.user_id);
    if (user && user.avatar_file_id) {
        const src = buildFileUrl(user.avatar_file_id, 'avatar');
        avatar.appendChild(el('img', {
            src,
            alt: user.username || 'avatar',
            onerror: () => { avatar.innerHTML = ''; }
        }));
    }

    // Add presence badge (only for visible statuses: online, away, dnd)
    const status = store.presenceCache.get(m.user_id) || 'offline';
    if (status === 'online' || status === 'away' || status === 'dnd') {
        const badge = el('span', { class: 'presence-badge ' + presenceClass(status) });
        avatar.appendChild(badge);
    }

    const createdAt = m.created_at || new Date().toISOString();
    const meta = el('div', { class: 'meta' }, [
        el('strong', {}, own ? (store.user?.username || 'me') : (user?.username || truncateId(m.user_id))),
        el('span', { class: 'msg-timestamp', 'data-created-at': createdAt }, localizeDate(createdAt)),
        m.edited_at ? el('span', { class: 'pill' }, 'edited') : null
    ]);
    const jumbo = isEmojiOnly(m.content);
    const content = el('div', { class: jumbo ? 'content jumbo' : 'content' }, replaceEmojisAndLinkify(m.content));
    const hasAttach = !!(m.file_url || m.file_id);
    const attach = hasAttach ? renderAttachment(m) : null;
    const reactionsRow = renderReactions(m);

    let replyIndicator = null;
    if (m.replying_to) {
        // Try to find the referenced message in the store
        const chanMsgs = store.messages.get(m.channel_id) || [];
        const refMsg = chanMsgs.find(msg => msg.id === m.replying_to);

        let replyText = refMsg ? (refMsg.content || (refMsg.filename ? '[Attachment]' : '')) : 'Loading...';
        let replyUser = 'Unknown';

        if (refMsg) {
            if (refMsg.user_id === store.user?.id) {
                replyUser = store.user?.username || 'You';
            } else {
                const u = store.users.get(refMsg.user_id);
                if (u) replyUser = u.username;
            }
        }

        if (!refMsg) {
            // Fetch the original message async; use data attribute to update the DOM
            // because fetchUser -> renderMessages may re-render and orphan element refs
            apiFetch(`/api/messages/${m.replying_to}`).then(fetchedMsg => {
                // Cache in a lightweight map so subsequent re-renders pick it up
                if (!store._replyCache) store._replyCache = new Map();
                store._replyCache.set(m.replying_to, fetchedMsg);
                // Find indicator in DOM by data attribute and update
                const indicator = document.querySelector(`.reply-indicator[data-reply-to="${m.replying_to}"]`);
                if (!indicator) return;
                const userNode = indicator.querySelector('.reply-user');
                const textNode = indicator.querySelector('.reply-text');
                if (!userNode || !textNode) return;
                let fUser = 'Unknown';
                if (fetchedMsg.user_id === store.user?.id) {
                    fUser = store.user?.username || 'You';
                } else {
                    const u = store.users.get(fetchedMsg.user_id);
                    if (u) fUser = u.username;
                }
                userNode.textContent = fUser + ':';
                textNode.textContent = fetchedMsg.content || (fetchedMsg.filename ? '[Attachment]' : '');
            }).catch(() => {
                if (!store._replyCache) store._replyCache = new Map();
                store._replyCache.set(m.replying_to, null);
                const indicator = document.querySelector(`.reply-indicator[data-reply-to="${m.replying_to}"]`);
                if (!indicator) return;
                const userNode = indicator.querySelector('.reply-user');
                const textNode = indicator.querySelector('.reply-text');
                if (userNode) userNode.textContent = 'Unknown:';
                if (textNode) textNode.textContent = 'Original message not found';
            });
        }

        // On re-render, check the cache for previously fetched replies
        if (!refMsg && store._replyCache && store._replyCache.has(m.replying_to)) {
            const cached = store._replyCache.get(m.replying_to);
            if (cached) {
                replyText = cached.content || (cached.filename ? '[Attachment]' : '');
                if (cached.user_id === store.user?.id) {
                    replyUser = store.user?.username || 'You';
                } else {
                    const u = store.users.get(cached.user_id);
                    if (u) replyUser = u.username;
                }
            } else {
                replyText = 'Original message not found';
            }
        }

        replyIndicator = el('div', {
            class: 'reply-indicator',
            'data-reply-to': m.replying_to,
            style: 'font-size:12px; color:var(--text-dim); margin-bottom:4px; display:flex; align-items:center; gap:6px; cursor:pointer;',
            onclick: async () => {
                const elTarget = document.querySelector(`.msg[data-msg-id="${m.replying_to}"]`);
                if (elTarget) {
                    elTarget.scrollIntoView({ behavior: 'smooth', block: 'center' });
                    elTarget.classList.add('search-target');
                    setTimeout(() => elTarget.classList.remove('search-target'), 2000);
                } else {
                    jumpToMessageContext(m.channel_id, m.replying_to);
                }
            }
        }, [
            el('i', { class: 'bi bi-reply' }),
            el('strong', { class: 'reply-user' }, replyUser + ':'),
            el('span', { class: 'reply-text', style: 'white-space:nowrap; overflow:hidden; text-overflow:ellipsis; max-width:200px;' }, replyText)
        ]);
    }

    const tools = el('div', { class: 'tools' }, []);

    // Reaction button
    tools.append(
        el('button', { class: 'iconbtn', title: 'React', onclick: (e) => { e.stopPropagation(); showReactionPicker(m.id, e.currentTarget); } }, el('i', { class: 'bi bi-emoji-smile' }))
    );

    // Reply button
    tools.append(
        el('button', { class: 'iconbtn', title: 'Reply', onclick: (e) => { e.stopPropagation(); showReplyPreview(m); } }, el('i', { class: 'bi bi-reply' }))
    );

    tools.append(
        el('button', {
            class: 'iconbtn',
            title: 'Flag for admin review',
            onclick: (e) => {
                e.stopPropagation();
                flagMessage(m.id, e.currentTarget);
            }
        }, el('i', { class: 'bi bi-flag' }))
    );

    if (own) {
        tools.append(
            el('button', { class: 'iconbtn', title: 'Edit', onclick: () => editMessage(m) }, el('i', { class: 'bi bi-pencil' })),
            el('button', { class: 'iconbtn', title: 'Delete', onclick: () => deleteMessage(m) }, el('i', { class: 'bi bi-trash' }))
        );
    }

    const msgRightItems = [];
    if (replyIndicator) msgRightItems.push(replyIndicator);
    msgRightItems.push(meta, content, attach, reactionsRow);

    return el('div', { class: 'msg' + (own ? ' highlight' : ''), 'data-msg-id': m.id, 'data-user-id': m.user_id }, [
        avatar, el('div', { class: 'msg-right' }, msgRightItems), tools
    ]);
}

function renderReactions(m) {
    const reactions = m.reactions || [];
    if (reactions.length === 0) return null;
    const row = el('div', { class: 'reactions-row' });
    for (const r of reactions) {
        const isActive = r.users && r.users.includes(store.user?.id);
        const isCustom = r.emoji.startsWith(':') && r.emoji.endsWith(':');
        let emojiDisplay;
        if (isCustom) {
            const name = r.emoji.slice(1, -1);
            emojiDisplay = el('img', { src: buildEmojiUrl(name), alt: name, class: 'reaction-emoji-img' });
        } else {
            emojiDisplay = r.emoji;
        }
        const badge = el('button', {
            class: 'reaction-badge' + (isActive ? ' active' : ''),
            title: r.users ? r.users.map(uid => {
                if (uid === store.user?.id) return store.user?.username || 'You';
                const u = store.users.get(uid);
                return u?.username || truncateId(uid);
            }).join(', ') : '',
            onclick: () => toggleReaction(m.id, r.emoji)
        }, [
            emojiDisplay,
            el('span', { class: 'reaction-count' }, String(r.count))
        ]);
        row.appendChild(badge);
    }
    return row;
}

async function toggleReaction(messageId, emoji) {
    try {
        await apiFetch(`/api/messages/${messageId}/reactions/${encodeURIComponent(emoji)}`, { method: 'PUT' });
    } catch (e) {
        console.error('Reaction toggle failed:', e);
    }
}

async function flagMessage(messageId, button) {
    if (button) button.disabled = true;
    try {
        await apiFetch(`/api/messages/${encodeURIComponent(messageId)}/flag`, { method: 'POST' });
        if (button) {
            button.classList.add('active');
            button.title = 'Flagged for admin review';
            setTimeout(() => {
                button.classList.remove('active');
                button.title = 'Flag for admin review';
            }, 1500);
        }
    } catch (e) {
        alert('Flag failed: ' + e.message);
    } finally {
        if (button) button.disabled = false;
    }
}

function showReactionPicker(messageId, anchorEl) {
    // Remove existing picker if any
    const existing = document.querySelector('.reaction-picker');
    if (existing) existing.remove();

    const picker = el('div', { class: 'reaction-picker' });

    // Unicode emojis
    for (const emoji of REACTION_EMOJIS) {
        picker.appendChild(el('button', {
            class: 'emoji-btn',
            onclick: (e) => {
                e.stopPropagation();
                toggleReaction(messageId, emoji);
                picker.remove();
            }
        }, emoji));
    }

    // Custom emojis
    if (store.customEmojis.size > 0) {
        const sep = el('div', { class: 'reaction-picker-sep' }, 'Custom');
        picker.appendChild(sep);
        store.customEmojis.forEach((emoji, name) => {
            picker.appendChild(el('button', {
                class: 'emoji-btn custom',
                title: `:${name}:`,
                onclick: (e) => {
                    e.stopPropagation();
                    toggleReaction(messageId, `:${name}:`);
                    picker.remove();
                }
            }, [el('img', { src: buildEmojiUrl(name), alt: name })]));
        });
    }

    // Position near the anchor button
    document.body.appendChild(picker);
    const rect = anchorEl.getBoundingClientRect();
    let top = rect.bottom + 4;
    let left = rect.left;
    // Keep picker within viewport
    const pw = picker.offsetWidth;
    const ph = picker.offsetHeight;
    if (left + pw > window.innerWidth) left = window.innerWidth - pw - 8;
    if (left < 4) left = 4;
    if (top + ph > window.innerHeight) top = rect.top - ph - 4;
    picker.style.top = top + 'px';
    picker.style.left = left + 'px';

    // Close on click outside or Escape
    const close = (e) => {
        if (!picker.contains(e.target)) { picker.remove(); document.removeEventListener('click', close); }
    };
    const closeKey = (e) => {
        if (e.key === 'Escape') { picker.remove(); document.removeEventListener('keydown', closeKey); }
    };
    setTimeout(() => {
        document.addEventListener('click', close);
        document.addEventListener('keydown', closeKey);
    }, 0);
}

/** Update reactions for a specific message in the DOM without full re-render */
export function updateMessageReactions(messageId, reactions) {
    const msgEl = document.querySelector(`.msg[data-msg-id="${messageId}"]`);
    if (!msgEl) return;
    // Update the store
    for (const [, arr] of store.messages) {
        const m = arr.find(x => x.id === messageId);
        if (m) {
            m.reactions = reactions;
            // Re-render reactions row
            const msgRight = msgEl.querySelector('.msg-right');
            const oldRow = msgRight.querySelector('.reactions-row');
            if (oldRow) oldRow.remove();
            const newRow = renderReactions(m);
            if (newRow) msgRight.appendChild(newRow);
            break;
        }
    }
}

/** Update presence badges in the DOM without re-rendering messages */
export function updatePresenceBadges() {
    const messages = document.querySelectorAll('.msg[data-user-id]');
    messages.forEach(msgEl => {
        const userId = msgEl.getAttribute('data-user-id');
        const avatar = msgEl.querySelector('.avatar');
        if (!avatar) return;

        // Remove existing badge
        const existingBadge = avatar.querySelector('.presence-badge');
        if (existingBadge) existingBadge.remove();

        // Add badge if status is visible (online, away, dnd)
        const status = store.presenceCache.get(userId) || 'offline';
        if (status === 'online' || status === 'away' || status === 'dnd') {
            const badge = el('span', { class: 'presence-badge ' + presenceClass(status) });
            avatar.appendChild(badge);
        }
    });
}

/** Update all message timestamps in the DOM */
export function updateAllTimestamps() {
    const timestamps = document.querySelectorAll('.msg-timestamp[data-created-at]');
    timestamps.forEach(span => {
        const createdAt = span.getAttribute('data-created-at');
        if (createdAt) {
            span.textContent = localizeDate(createdAt);
        }
    });
}

// Update timestamps every minute
setInterval(updateAllTimestamps, 60000);

export function renderMessages(channelId) {
    if (channelId !== store.currentChannelId) return;
    const wrap = $('#messages');
    wrap.innerHTML = '';
    addLoadOlderButton();
    const arr = store.messages.get(channelId) || [];
    arr.forEach(msg => {
        wrap.appendChild(renderMessageItem(msg));
    });
}

export async function fetchMessagesPage(channelId, beforeId = null) {
    let url = `/api/channels/${channelId}/messages?limit=50`;
    if (beforeId) url += '&before=' + encodeURIComponent(beforeId);
    let page = await apiFetch(url);
    page = page.map(m => {
        if (!m.file_url && m.file_id) return { ...m, file_url: `/files/${m.file_id}/file` };
        return m;
    });
    page.reverse();
    try { prefetchUsers(page.map(m => m.user_id)); } catch (_) { }

    const list = store.messages.get(channelId) || [];
    const isFirstLoad = list.length === 0;
    const atBottom = isScrolledToBottom();

    const have = new Set(list.map(m => m.id));
    const merged = beforeId ? [...page.filter(m => !have.has(m.id)), ...list] : [...list, ...page.filter(m => !have.has(m.id))];
    store.messages.set(channelId, merged);
    if (page.length) {
        store.oldestMessageId.set(channelId, merged[0].id);
    }

    renderMessages(channelId);
    if (isFirstLoad || atBottom) scrollToBottom();
}

// Attachment Preview
export function showAttachmentPreview(file) {
    const preview = $('#attachmentPreview');
    const thumb = $('#attachPreviewThumb');
    const name = $('#attachPreviewName');
    const size = $('#attachPreviewSize');

    if (!preview || !file) return;

    // Reset
    preview.style.backgroundImage = 'linear-gradient(90deg, var(--glass-strong) 0%, var(--glass) 0%)';
    thumb.innerHTML = '';

    // Set info
    name.textContent = file.name;
    size.textContent = formatFileSize(file.size);

    // Thumbnail
    if (file.type.startsWith('image/')) {
        const img = document.createElement('img');
        img.src = URL.createObjectURL(file);
        img.onload = () => URL.revokeObjectURL(img.src);
        thumb.appendChild(img);
    } else {
        const i = document.createElement('i');
        i.className = 'bi bi-file-earmark';
        thumb.appendChild(i);
    }

    preview.classList.remove('hidden');
}

export function hideAttachmentPreview() {
    const preview = $('#attachmentPreview');
    if (!preview) return;
    preview.classList.add('hidden');
    // Reset background
    preview.style.backgroundImage = '';
}

export async function sendMessage() {
    connectWs(); // Ensure we are connected
    const content = $('#msgInput').value.trim();
    const fileInput = $('#attachFile');
    let file_id = null;

    // Check for file from file input OR from paste/drop (pendingAttachment)
    const fileToUpload = (fileInput.files && fileInput.files[0]) || store.pendingAttachment;

    if (fileToUpload) {
        // Use XHR for progress
        const fd = new FormData();
        fd.append('file', fileToUpload);

        try {
            const data = await new Promise((resolve, reject) => {
                const xhr = new XMLHttpRequest();
                xhr.open('POST', store.baseUrl + '/api/files');
                if (store.accessToken) {
                    xhr.setRequestHeader('Authorization', 'Bearer ' + store.accessToken);
                }

                xhr.upload.onprogress = (e) => {
                    if (e.lengthComputable) {
                        const pct = (e.loaded / e.total) * 100;
                        const preview = $('#attachmentPreview');
                        if (preview && !preview.classList.contains('hidden')) {
                            preview.style.backgroundImage = `linear-gradient(90deg, var(--glass-strong) ${pct}%, var(--glass) ${pct}%)`;
                        }
                    }
                };

                xhr.onload = () => {
                    if (xhr.status >= 200 && xhr.status < 300) {
                        try {
                            const res = JSON.parse(xhr.responseText);
                            resolve(res);
                        } catch (e) {
                            reject(new Error('Invalid response'));
                        }
                    } else {
                        let msg = 'File upload failed';
                        try {
                            const d = JSON.parse(xhr.responseText);
                            if (d.error) msg = d.error;
                        } catch { }
                        reject(new Error(msg));
                    }
                };

                xhr.onerror = () => reject(new Error('Network error during upload'));
                xhr.send(fd);
            });

            file_id = data.file_id;
        } catch (e) {
            alert(e.message);
            // Don't clear message if upload failed, so user can try again
            return;
        }
    }

    if (!content && !file_id) return;
    $('#msgInput').value = '';
    $('#msgInput').placeholder = ' '; // Reset placeholder
    fileInput.value = '';
    store.pendingAttachment = null; // Clear pending attachment
    const replyingToId = store.pendingReplyTo ? store.pendingReplyTo.id : null;
    hideAttachmentPreview(); // Hide preview on success
    hideReplyPreview(); // Hide reply preview on success

    try {
        await apiFetch(`/api/channels/${store.currentChannelId}/messages`, {
            method: 'POST',
            body: JSON.stringify({ content: content || null, file_id: file_id || null, replying_to: replyingToId })
        });
    } catch (e) {
        alert('Send failed: ' + e.message);
    }
    scrollToBottom();
}

export async function editMessage(m) {
    const text = prompt('Edit message:', m.content || '');
    if (text === null) return;
    try {
        await apiFetch(`/api/messages/${m.id}`, { method: 'PATCH', body: JSON.stringify({ content: text }) });
    } catch (e) { alert('Edit failed: ' + e.message); }
}

export async function deleteMessage(m) {
    if (!confirm('Delete this message?')) return;
    try {
        await apiFetch(`/api/messages/${m.id}`, { method: 'DELETE' });
    } catch (e) { alert('Delete failed: ' + e.message); }
}
