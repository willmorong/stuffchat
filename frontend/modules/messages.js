import { store } from './store.js';
import { apiBlobFetch, apiFetch, apiUploadWithProgress } from './api.js';

window.addEventListener('DOMContentLoaded', () => {
    const btnCancelReply = $('#btnCancelReply');
    if (btnCancelReply) {
        btnCancelReply.addEventListener('click', () => {
            hideReplyPreview();
        });
    }
});
import { connectWs } from './socket.js';
import { $, el, absFileUrl, buildFileUrl, buildAvatarUrl, setIf, truncateId, presenceClass, localizeDate, replaceEmojisAndLinkify, isEmojiOnly, formatFileSize } from './utils.js';
import { prefetchUsers } from './users.js';
import { buildEmojiUrl, fetchEmojis } from './emojis.js';

function isSafeHttpUrl(raw) {
    try {
        const u = new URL(raw);
        return u.protocol === 'http:' || u.protocol === 'https:';
    } catch {
        return false;
    }
}

function replaceEmojisOnly(text) {
    if (!text) return [];
    const emojiRegex = /:([a-z0-9_-]+):/g;
    const parts = [];
    let lastIndex = 0;
    let match;
    while ((match = emojiRegex.exec(text)) !== null) {
        fetchEmojis();
        const emojiName = match[1];
        if (store.customEmojis.has(emojiName)) {
            if (match.index > lastIndex) {
                parts.push(text.slice(lastIndex, match.index));
            }
            parts.push(el('img', {
                src: buildEmojiUrl(emojiName),
                class: 'emoji-inline',
                alt: `:${emojiName}:`,
                title: `:${emojiName}:`
            }));
            lastIndex = match.index + match[0].length;
        }
    }
    if (lastIndex < text.length) {
        parts.push(text.slice(lastIndex));
    }
    return parts.length ? parts : [text];
}

function isWordChar(ch) {
    return !!ch && /[A-Za-z0-9]/.test(ch);
}

function findClosingDelimiter(text, start, delim, requireWordBoundary) {
    let idx = start;
    while (idx < text.length) {
        const pos = text.indexOf(delim, idx);
        if (pos === -1) return -1;
        // Skip escaped delimiters
        if (pos > 0 && text[pos - 1] === '\\') {
            idx = pos + delim.length;
            continue;
        }
        // Closing delimiter cannot be preceded by whitespace
        if (pos > start && !/\s/.test(text[pos - 1])) {
            const after = text[pos + delim.length];
            if (!requireWordBoundary || !isWordChar(after)) {
                return pos;
            }
        }
        idx = pos + 1;
    }
    return -1;
}

function matchMarkdownLink(text, start) {
    if (text[start] !== '[') return null;
    let depth = 0;
    let labelEnd = -1;
    for (let i = start + 1; i < text.length; i++) {
        if (text[i] === '\\' && i + 1 < text.length) {
            i++;
            continue;
        }
        if (text[i] === '[') depth++;
        else if (text[i] === ']') {
            if (depth === 0) {
                labelEnd = i;
                break;
            }
            depth--;
        }
    }
    if (labelEnd === -1 || text[labelEnd + 1] !== '(') return null;

    let parenDepth = 0;
    let urlEnd = -1;
    for (let i = labelEnd + 2; i < text.length; i++) {
        const ch = text[i];
        if (/\s/.test(ch)) return null;
        if (ch === '(') parenDepth++;
        else if (ch === ')') {
            if (parenDepth === 0) {
                urlEnd = i;
                break;
            }
            parenDepth--;
        }
    }
    if (urlEnd === -1) return null;

    const label = text.slice(start + 1, labelEnd);
    const url = text.slice(labelEnd + 2, urlEnd);
    if (!label || !url) return null;
    return { label, url, end: urlEnd + 1 };
}

export function renderInlineMarkdown(text, depth = 0, opts = {}) {
    if (!text) return [];
    const nodes = [];
    let plain = '';

    const flushPlain = () => {
        if (!plain) return;
        const rendered = opts.inLink ? replaceEmojisOnly(plain) : replaceEmojisAndLinkify(plain);
        nodes.push(...rendered);
        plain = '';
    };

    let i = 0;
    while (i < text.length) {
        const ch = text[i];

        // Backslash escape for basic Markdown characters
        if (ch === '\\' && i + 1 < text.length && '*_`[]\\~'.includes(text[i + 1])) {
            plain += text[i + 1];
            i += 2;
            continue;
        }

        // Inline code: `code`
        if (ch === '`') {
            let ticks = 1;
            while (text[i + ticks] === '`') ticks++;
            const fence = '`'.repeat(ticks);
            const closeIdx = text.indexOf(fence, i + ticks);
            if (closeIdx !== -1) {
                let codeText = text.slice(i + ticks, closeIdx);
                if (ticks > 1 && codeText.startsWith(' ') && codeText.endsWith(' ') && codeText.trim().length > 0) {
                    codeText = codeText.slice(1, -1);
                }
                flushPlain();
                nodes.push(el('code', { class: 'md-inline-code' }, codeText));
                i = closeIdx + ticks;
                continue;
            }
        }

        // Markdown link: [label](https://...)
        if (ch === '[' && !opts.inLink) {
            const link = matchMarkdownLink(text, i);
            if (link && isSafeHttpUrl(link.url)) {
                flushPlain();
                nodes.push(el('a', {
                    href: link.url,
                    target: '_blank',
                    rel: 'noopener noreferrer'
                }, renderInlineMarkdown(link.label, depth + 1, { ...opts, inLink: true })));
                i = link.end;
                continue;
            }
        }

        // Strikethrough: ~~text~~
        if (ch === '~' && depth < 4 && text.startsWith('~~', i) && text[i + 2] !== '~') {
            if (i + 2 < text.length && !/\s/.test(text[i + 2])) {
                const closeIdx = findClosingDelimiter(text, i + 2, '~~', false);
                if (closeIdx !== -1) {
                    const inner = text.slice(i + 2, closeIdx);
                    flushPlain();
                    nodes.push(el('del', {}, renderInlineMarkdown(inner, depth + 1, opts)));
                    i = closeIdx + 2;
                    continue;
                }
            }
        }

        // Bold & italic: ***, **, *, ___, __, _
        if ((ch === '*' || ch === '_') && depth < 4) {
            const requireWordBoundary = ch === '_';
            const prevChar = i > 0 ? text[i - 1] : '';
            if (!requireWordBoundary || !isWordChar(prevChar)) {
                let matched = false;
                for (const len of [3, 2, 1]) {
                    const delim = ch.repeat(len);
                    if (!text.startsWith(delim, i)) continue;
                    // Avoid matching *** as ** when the next char is also the delimiter
                    if (text[i + len] === ch) continue;
                    // Opening delimiter cannot be followed by whitespace
                    if (i + len >= text.length || /\s/.test(text[i + len])) continue;
                    const closeIdx = findClosingDelimiter(text, i + len, delim, requireWordBoundary);
                    if (closeIdx !== -1) {
                        const inner = text.slice(i + len, closeIdx);
                        flushPlain();
                        const children = renderInlineMarkdown(inner, depth + 1, opts);
                        if (len === 3) {
                            nodes.push(el('strong', {}, el('em', {}, children)));
                        } else if (len === 2) {
                            nodes.push(el('strong', {}, children));
                        } else {
                            nodes.push(el('em', {}, children));
                        }
                        i = closeIdx + len;
                        matched = true;
                        break;
                    }
                }
                if (matched) continue;
            }
        }

        plain += ch;
        i++;
    }

    flushPlain();
    return nodes;
}

function splitTableRow(line) {
    let trimmed = line.trim();
    if (!trimmed.includes('|')) return null;
    if (trimmed.startsWith('|')) trimmed = trimmed.slice(1);
    if (trimmed.endsWith('|') && !trimmed.endsWith('\\|')) trimmed = trimmed.slice(0, -1);

    const cells = [];
    let current = '';
    for (let i = 0; i < trimmed.length; i++) {
        if (trimmed[i] === '\\' && trimmed[i + 1] === '|') {
            current += '|';
            i++;
        } else if (trimmed[i] === '|') {
            cells.push(current.trim());
            current = '';
        } else {
            current += trimmed[i];
        }
    }
    cells.push(current.trim());
    return cells.length ? cells : null;
}

function parseTableSeparator(line, expectedCols) {
    const cells = splitTableRow(line);
    if (!cells || cells.length !== expectedCols) return null;
    const alignments = [];
    for (const cell of cells) {
        if (!/^:?-{1,}:?$/.test(cell)) return null;
        const left = cell.startsWith(':');
        const right = cell.endsWith(':');
        if (left && right) alignments.push('center');
        else if (right) alignments.push('right');
        else if (left) alignments.push('left');
        else alignments.push(null);
    }
    return alignments;
}

function copyCodeToClipboard(codeText, btn) {
    const showCopied = () => {
        btn.classList.add('copied');
        btn.title = 'Copied!';
        btn.replaceChildren(el('i', { class: 'bi bi-check2' }));
        setTimeout(() => {
            btn.classList.remove('copied');
            btn.title = 'Copy code';
            btn.replaceChildren(el('i', { class: 'bi bi-clipboard' }));
        }, 1500);
    };

    if (typeof navigator !== 'undefined' && navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(codeText).then(showCopied).catch(() => {});
    }
}

function matchListItem(line) {
    const ul = line.match(/^([ \t]*)[-*+][ \t]+(.*)$/);
    if (ul) {
        return { tag: 'ul', indent: ul[1].replace(/\t/g, '  ').length, text: ul[2] };
    }
    const ol = line.match(/^([ \t]*)(\d+)\.[ \t]+(.*)$/);
    if (ol) {
        return { tag: 'ol', indent: ol[1].replace(/\t/g, '  ').length, text: ol[3], start: Number(ol[2]) };
    }
    return null;
}

function isHorizontalRule(line) {
    return /^[ \t]*(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$/.test(line);
}

export function renderMarkdown(text, blockDepth = 0) {
    if (!text) return [];
    const lines = text.replace(/\r\n/g, '\n').split('\n');
    const out = [];
    let textBuffer = [];

    const flushText = (beforeBlock = false) => {
        if (beforeBlock && textBuffer.length && textBuffer[textBuffer.length - 1].trim() === '') {
            textBuffer.pop();
        }
        if (!textBuffer.length) return;
        textBuffer.forEach((line, idx) => {
            if (idx > 0) out.push('\n');
            out.push(...renderInlineMarkdown(line));
        });
        textBuffer = [];
    };

    const skipBlankAfterBlock = () => {
        if (i < lines.length && lines[i].trim() === '') i++;
    };

    let i = 0;
    while (i < lines.length) {
        const line = lines[i];

        // Fenced code block: ```lang ... ```
        const fenceMatch = line.match(/^```([^\s`]*)\s*$/);
        if (fenceMatch) {
            flushText(true);
            const lang = fenceMatch[1].replace(/[^a-zA-Z0-9_+-]/g, '');
            const codeLines = [];
            i++;
            while (i < lines.length && !/^```\s*$/.test(lines[i])) {
                codeLines.push(lines[i]);
                i++;
            }
            if (i < lines.length && /^```\s*$/.test(lines[i])) i++;
            const codeText = codeLines.join('\n');
            const codeAttrs = lang ? { class: `language-${lang}` } : {};
            const copyBtn = el('button', {
                type: 'button',
                class: 'md-codeblock-copy',
                title: 'Copy code',
                'aria-label': 'Copy code',
                onclick: (e) => {
                    e.stopPropagation();
                    copyCodeToClipboard(codeText, copyBtn);
                }
            }, el('i', { class: 'bi bi-clipboard' }));
            out.push(el('div', { class: 'md-codeblock-wrap' }, [
                copyBtn,
                el('pre', { class: 'md-codeblock' }, el('code', codeAttrs, codeText))
            ]));
            skipBlankAfterBlock();
            continue;
        }

        // ATX heading: # H1 .. ###### H6 (requires space after # so #channel stays plain text)
        const headingMatch = line.match(/^(#{1,6})[ \t]+(.+?)(?:[ \t]+#+[ \t]*)?$/);
        if (headingMatch) {
            flushText(true);
            const level = headingMatch[1].length;
            out.push(el(`h${level}`, { class: `md-heading md-h${level}` }, renderInlineMarkdown(headingMatch[2])));
            i++;
            skipBlankAfterBlock();
            continue;
        }

        // GFM pipe table: header + separator + 0+ body rows
        if (i + 1 < lines.length && line.includes('|') && lines[i + 1].includes('|')) {
            const headerCells = splitTableRow(line);
            const alignments = headerCells ? parseTableSeparator(lines[i + 1], headerCells.length) : null;
            if (headerCells && alignments) {
                flushText(true);
                const colCount = headerCells.length;
                const thead = el('thead', {}, el('tr', {}, headerCells.map((cell, idx) => {
                    const attrs = alignments[idx] ? { style: `text-align:${alignments[idx]}` } : {};
                    return el('th', attrs, renderInlineMarkdown(cell));
                })));

                i += 2;
                const bodyRows = [];
                while (i < lines.length && lines[i].trim() !== '' && lines[i].includes('|') && !/^```/.test(lines[i])) {
                    const rowCells = splitTableRow(lines[i]);
                    if (!rowCells) break;
                    const tds = [];
                    for (let c = 0; c < colCount; c++) {
                        const attrs = alignments[c] ? { style: `text-align:${alignments[c]}` } : {};
                        tds.push(el('td', attrs, renderInlineMarkdown(rowCells[c] ?? '')));
                    }
                    bodyRows.push(el('tr', {}, tds));
                    i++;
                }

                const tableChildren = [thead];
                if (bodyRows.length) tableChildren.push(el('tbody', {}, bodyRows));
                out.push(el('div', { class: 'md-table-wrap' }, el('table', { class: 'md-table' }, tableChildren)));
                skipBlankAfterBlock();
                continue;
            }
        }

        // Horizontal rule: ---, ***, ___
        if (isHorizontalRule(line)) {
            flushText(true);
            out.push(el('hr', { class: 'md-hr' }));
            i++;
            skipBlankAfterBlock();
            continue;
        }

        // Blockquote: > ...
        if (/^>[ \t]?/.test(line) && blockDepth < 4) {
            flushText(true);
            const quoteLines = [];
            while (i < lines.length && /^>[ \t]?/.test(lines[i])) {
                quoteLines.push(lines[i].replace(/^>[ \t]?/, ''));
                i++;
            }
            out.push(el('blockquote', { class: 'md-blockquote' }, renderMarkdown(quoteLines.join('\n'), blockDepth + 1)));
            skipBlankAfterBlock();
            continue;
        }

        // Bullet or numbered list (supports nested sub-lists)
        const firstItem = matchListItem(line);
        if (firstItem) {
            flushText(true);
            const rootAttrs = { class: 'md-list' };
            if (firstItem.tag === 'ol' && firstItem.start && firstItem.start !== 1) {
                rootAttrs.start = String(firstItem.start);
            }
            const rootList = el(firstItem.tag, rootAttrs);
            const stack = [{ indent: firstItem.indent, tag: firstItem.tag, listEl: rootList, lastLi: null }];

            while (i < lines.length) {
                if (isHorizontalRule(lines[i])) break;
                const item = matchListItem(lines[i]);
                if (!item) break;

                // Top-level switch between unordered and ordered ends this list
                if (item.indent <= stack[0].indent && item.tag !== stack[0].tag) break;

                while (stack.length > 1 && item.indent < stack[stack.length - 1].indent) {
                    stack.pop();
                }

                let top = stack[stack.length - 1];
                if (item.indent > top.indent && top.lastLi) {
                    const nestedAttrs = { class: 'md-list' };
                    if (item.tag === 'ol' && item.start && item.start !== 1) {
                        nestedAttrs.start = String(item.start);
                    }
                    const nestedList = el(item.tag, nestedAttrs);
                    top.lastLi.appendChild(nestedList);
                    top = { indent: item.indent, tag: item.tag, listEl: nestedList, lastLi: null };
                    stack.push(top);
                } else if (item.tag !== top.tag) {
                    break;
                }

                const li = el('li', {}, renderInlineMarkdown(item.text));
                top.listEl.appendChild(li);
                top.lastLi = li;
                i++;
            }

            out.push(rootList);
            skipBlankAfterBlock();
            continue;
        }

        textBuffer.push(line);
        i++;
    }

    flushText();
    return out;
}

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

    const isImage = message.file_mime?.startsWith('image/') || imageExts.includes(ext);
    const isVideo = videoExts.includes(ext);
    const isAudio = audioExts.includes(ext);
    const isMedia = isImage || isVideo || isAudio;
    const previewPath = message.preview_url || null;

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
                        setTimeout(fail, 65000);
                        setTimeout(() => {
                            if (objectUrl) URL.revokeObjectURL(objectUrl);
                        }, 60000);
                    })
                    .catch(() => {
                        if (!settled) {
                            img.src = url;
                            setTimeout(fail, 65000);
                        }
                    });
            } else {
                img.src = url;
                setTimeout(fail, 65000);
            }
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
        const src = buildAvatarUrl(user.avatar_file_id);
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
        user?.is_bot ? el('span', { class: 'bot-badge' }, 'BOT') : null,
        el('span', { class: 'msg-timestamp', 'data-created-at': createdAt }, localizeDate(createdAt)),
        m.edited_at ? el('span', { class: 'pill' }, 'edited') : null
    ]);
    const jumbo = isEmojiOnly(m.content);
    const content = el('div', { class: jumbo ? 'content jumbo' : 'content' }, jumbo ? replaceEmojisAndLinkify(m.content) : renderMarkdown(m.content));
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
    await connectWs(); // This may refresh an access token before an upload.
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
            const data = await apiUploadWithProgress('/api/files', fd, (e) => {
                    if (e.lengthComputable) {
                        const pct = (e.loaded / e.total) * 100;
                        const preview = $('#attachmentPreview');
                        if (preview && !preview.classList.contains('hidden')) {
                            preview.style.backgroundImage = `linear-gradient(90deg, var(--glass-strong) ${pct}%, var(--glass) ${pct}%)`;
                        }
                    }
            });

            file_id = data.file_id;
        } catch (e) {
            alert(e.message);
            // Don't clear message if upload failed, so user can try again
            return;
        }
    }

    if (!content && !file_id) return;
    hideCommandPopup();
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
            body: JSON.stringify({
                client_message_id: globalThis.crypto?.randomUUID?.(),
                content: content || null,
                file_id: file_id || null,
                replying_to: replyingToId
            })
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

// --- Bot Slash Command Autocomplete ---

let commandMatches = [];
let commandActiveIndex = 0;
let commandNavigated = false;

export function filterCommands(commands, inputValue) {
    if (!Array.isArray(commands) || !commands.length || typeof inputValue !== 'string') return [];
    const m = inputValue.match(/^\/([a-z0-9_-]*)$/i);
    if (!m) return [];
    const q = m[1].toLowerCase();
    const matched = commands.filter(cmd => !q || (cmd.name || '').toLowerCase().includes(q));
    return matched.sort((a, b) => {
        const an = (a.name || '').toLowerCase();
        const bn = (b.name || '').toLowerCase();
        const aStarts = q ? (an.startsWith(q) ? 0 : 1) : 0;
        const bStarts = q ? (bn.startsWith(q) ? 0 : 1) : 0;
        if (aStarts !== bStarts) return aStarts - bStarts;
        return an.localeCompare(bn) || (a.bot_username || '').localeCompare(b.bot_username || '');
    });
}

export async function fetchChannelCommands(channelId) {
    if (!channelId) return [];
    try {
        const list = await apiFetch(`/api/channels/${encodeURIComponent(channelId)}/commands`);
        const commands = Array.isArray(list) ? list : [];
        if (store.channelCommands) {
            store.channelCommands.set(channelId, commands);
        }
        if (channelId === store.currentChannelId) {
            updateCommandAutocomplete();
        }
        return commands;
    } catch (e) {
        console.warn('Failed to fetch channel commands', e);
        return [];
    }
}

export function hideCommandPopup() {
    commandMatches = [];
    commandActiveIndex = 0;
    commandNavigated = false;
    const popup = $('#commandPopup');
    if (popup) {
        popup.classList.add('hidden');
        popup.replaceChildren();
    }
}

function applyCommand(cmd) {
    const input = $('#msgInput');
    if (!input || !cmd) return;
    const text = cmd.usage ? `/${cmd.name} ` : `/${cmd.name}`;
    input.value = text;
    if (typeof input.selectionStart === 'number') {
        input.selectionStart = input.selectionEnd = text.length;
    }
    hideCommandPopup();
    input.focus();
}

function renderCommandPopup() {
    const popup = $('#commandPopup');
    if (!popup) return;
    if (!commandMatches.length) {
        hideCommandPopup();
        return;
    }

    const rows = commandMatches.map((cmd, idx) => {
        const isActive = idx === commandActiveIndex;
        const leftChildren = [
            el('span', { class: 'command-name' }, `/${cmd.name}`),
            cmd.usage ? el('span', { class: 'command-usage' }, cmd.usage) : null,
        ];
        const info = el('div', { class: 'command-info' }, [
            el('div', { class: 'command-header' }, leftChildren),
            cmd.description ? el('div', { class: 'command-desc' }, cmd.description) : null,
        ]);
        const botTag = el('div', { class: 'command-bot' }, [
            el('span', {}, cmd.bot_username || 'bot'),
            el('span', { class: 'bot-badge' }, 'BOT'),
        ]);
        const item = el('div', {
            class: 'command-item' + (isActive ? ' active' : ''),
            role: 'option',
            'aria-selected': isActive ? 'true' : 'false',
            onmouseenter: () => {
                if (commandActiveIndex !== idx) {
                    commandActiveIndex = idx;
                    renderCommandPopup();
                }
            },
            onmousedown: (e) => {
                e.preventDefault();
                applyCommand(cmd);
            },
        }, [info, botTag]);
        return item;
    });

    popup.replaceChildren(...rows);
    popup.classList.remove('hidden');
}

export function updateCommandAutocomplete() {
    const input = $('#msgInput');
    const popup = $('#commandPopup');
    if (!input || !popup) return;

    const commands = store.channelCommands?.get(store.currentChannelId) || [];
    const matches = filterCommands(commands, input.value);
    if (!matches.length) {
        hideCommandPopup();
        return;
    }
    commandMatches = matches;
    commandActiveIndex = Math.min(commandActiveIndex, matches.length - 1);
    commandNavigated = false;
    renderCommandPopup();
}

export function handleCommandKeydown(e) {
    const popup = $('#commandPopup');
    if (!popup || popup.classList.contains('hidden') || !commandMatches.length) {
        return false;
    }

    if (e.key === 'ArrowDown') {
        e.preventDefault();
        commandActiveIndex = (commandActiveIndex + 1) % commandMatches.length;
        commandNavigated = true;
        renderCommandPopup();
        return true;
    }
    if (e.key === 'ArrowUp') {
        e.preventDefault();
        commandActiveIndex = (commandActiveIndex - 1 + commandMatches.length) % commandMatches.length;
        commandNavigated = true;
        renderCommandPopup();
        return true;
    }
    if (e.key === 'Escape') {
        e.preventDefault();
        hideCommandPopup();
        return true;
    }
    if (e.key === 'Tab') {
        e.preventDefault();
        applyCommand(commandMatches[commandActiveIndex]);
        return true;
    }
    if (e.key === 'Enter' && !e.shiftKey) {
        const active = commandMatches[commandActiveIndex];
        const input = $('#msgInput');
        const exactNoArgs = active && !active.usage && !commandNavigated &&
            input && input.value.trim().toLowerCase() === `/${active.name}`;
        if (exactNoArgs) {
            hideCommandPopup();
            return false;
        }
        e.preventDefault();
        applyCommand(active);
        return true;
    }
    return false;
}

export function initCommandAutocomplete() {
    const input = $('#msgInput');
    const popup = $('#commandPopup');
    if (!input || !popup) return;

    input.addEventListener('input', () => {
        commandActiveIndex = 0;
        updateCommandAutocomplete();
    });

    document.addEventListener('click', (e) => {
        if (!popup.contains(e.target) && e.target !== input) {
            hideCommandPopup();
        }
    });
}
