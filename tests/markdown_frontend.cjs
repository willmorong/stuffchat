// Run: node --experimental-vm-modules tests/markdown_frontend.cjs
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function makeNode(tag) {
    const classSet = new Set();
    return {
        tagName: tag.toUpperCase(),
        get className() { return [...classSet].join(' '); },
        set className(val) {
            classSet.clear();
            String(val || '').split(/\s+/).filter(Boolean).forEach(c => classSet.add(c));
        },
        classList: {
            add(...cls) { cls.forEach(c => classSet.add(c)); },
            remove(...cls) { cls.forEach(c => classSet.delete(c)); },
            contains(c) { return classSet.has(c); },
        },
        attrs: {},
        style: { cssText: '' },
        children: [],
        listeners: {},
        value: '',
        selectionStart: 0,
        selectionEnd: 0,
        focus() {},
        contains(el) { return el === this; },
        setAttribute(k, v) { this.attrs[k] = String(v); },
        getAttribute(k) { return this.attrs[k] ?? null; },
        addEventListener(type, fn) { this.listeners[type] = fn; },
        appendChild(child) { this.children.push(child); return child; },
        append(...items) { items.forEach(i => { if (i !== null && i !== undefined) this.children.push(i); }); },
        replaceChildren(...items) { this.children = items; },
        querySelector() { return null; },
    };
}

function toHtml(node) {
    if (node === null || node === undefined) return '';
    if (typeof node === 'string') return node;
    if (node.nodeType === 3) return node.text;
    const tag = node.tagName.toLowerCase();
    const attrs = [];
    if (node.className) attrs.push(`class="${node.className}"`);
    if (node.style && node.style.cssText) attrs.push(`style="${node.style.cssText}"`);
    for (const [k, v] of Object.entries(node.attrs)) {
        attrs.push(`${k}="${v}"`);
    }
    const open = attrs.length ? `<${tag} ${attrs.join(' ')}>` : `<${tag}>`;
    const inner = node.children.map(toHtml).join('');
    return `${open}${inner}</${tag}>`;
}

function renderListToHtml(nodes) {
    return nodes.map(toHtml).join('');
}

const store = {
    baseUrl: 'https://chat.example.com',
    user: { id: 'me-1', username: 'will', is_bot: false },
    users: new Map([
        ['bot-1', { id: 'bot-1', username: 'claude-bot', is_bot: true }],
        ['human-1', { id: 'human-1', username: 'alice', is_bot: false }],
    ]),
    presenceCache: new Map(),
    customEmojis: new Map([['party', { name: 'party' }]]),
    messages: new Map(),
    oldestMessageId: new Map(),
    channelCommands: new Map(),
    currentChannelId: 'c-1',
    pendingReplyTo: null,
};

const domById = new Map([
    ['#msgInput', makeNode('textarea')],
    ['#commandPopup', makeNode('div')],
]);
domById.get('#commandPopup').classList.add('hidden');

const context = vm.createContext({
    store,
    URL,
    Date,
    setInterval() { return 0; },
    setTimeout() { return 0; },
    window: { addEventListener() {} },
    document: {
        createElement: tag => makeNode(tag),
        createTextNode: text => ({ nodeType: 3, text: String(text) }),
        querySelector: sel => domById.get(sel) || null,
        addEventListener() {},
    },
});

const storeMod = new vm.SourceTextModule('export const store = globalThis.store;', { context });
const apiMod = new vm.SourceTextModule(`
    export async function apiBlobFetch() {}
    export async function apiFetch() { return {}; }
    export async function apiUploadWithProgress() { return {}; }
`, { context });
const socketMod = new vm.SourceTextModule('export async function connectWs() {}', { context });
const usersMod = new vm.SourceTextModule('export async function prefetchUsers() {}', { context });
const emojisMod = new vm.SourceTextModule(`
    export function fetchEmojis() {}
    export function buildEmojiUrl(name) { return 'https://chat.example.com/emojis/' + name + '/image'; }
`, { context });

const utilsMod = new vm.SourceTextModule(
    fs.readFileSync('frontend/modules/utils.js', 'utf8'),
    { context }
);
const messagesMod = new vm.SourceTextModule(
    fs.readFileSync('frontend/modules/messages.js', 'utf8'),
    { context }
);

const modules = {
    './store.js': storeMod,
    './api.js': apiMod,
    './socket.js': socketMod,
    './users.js': usersMod,
    './emojis.js': emojisMod,
    './utils.js': utilsMod,
};

async function run() {
    await utilsMod.link(spec => modules[spec]);
    await utilsMod.evaluate();
    await messagesMod.link(spec => modules[spec]);
    await messagesMod.evaluate();

    const {
        renderMarkdown,
        renderMessageItem,
        filterCommands,
        updateCommandAutocomplete,
        handleCommandKeydown,
    } = messagesMod.namespace;

    // Bold, italic, bold+italic, nesting, strikethrough
    assert.equal(
        renderListToHtml(renderMarkdown('**bold** *italic* ***both*** **outer *inner* text** ~~old~~')),
        '<strong>bold</strong> <em>italic</em> <strong><em>both</em></strong> <strong>outer <em>inner</em> text</strong> <del>old</del>'
    );

    // Underscore word-boundary protection (snake_case untouched, standalone _em_ and __strong__ work)
    assert.equal(
        renderListToHtml(renderMarkdown('call my_func_name with _emphasis_ and __strong__')),
        'call my_func_name with <em>emphasis</em> and <strong>strong</strong>'
    );

    // Math/stray asterisks stay plain text
    assert.equal(
        renderListToHtml(renderMarkdown('2 * 3 + 4 * 5')),
        '2 * 3 + 4 * 5'
    );

    // Bullet and numbered lists (including nested sub-lists)
    assert.equal(
        renderListToHtml(renderMarkdown('* first item\n  - nested **child**\n* second item')),
        '<ul class="md-list"><li>first item<ul class="md-list"><li>nested <strong>child</strong></li></ul></li><li>second item</li></ul>'
    );
    assert.equal(
        renderListToHtml(renderMarkdown('1. step one\n2. step `two`')),
        '<ol class="md-list"><li>step one</li><li>step <code class="md-inline-code">two</code></li></ol>'
    );

    // Blockquotes and horizontal rules
    assert.equal(
        renderListToHtml(renderMarkdown('> **Note:** check this\n> - point a\n\n---\n\nAfter')),
        '<blockquote class="md-blockquote"><strong>Note:</strong> check this<ul class="md-list"><li>point a</li></ul></blockquote><hr class="md-hr"></hr>After'
    );

    // Inline code protects interior formatting, links, and emojis
    assert.equal(
        renderListToHtml(renderMarkdown('Use `**not bold** ~~nope~~ :party: https://x.com` now')),
        'Use <code class="md-inline-code">**not bold** ~~nope~~ :party: https://x.com</code> now'
    );

    // Fenced code blocks protect interior text, include copy button, and carry sanitized language class
    const codeHtml = renderListToHtml(renderMarkdown('Before\n```rust\nlet x = **y**;\n```\nAfter'));
    assert.ok(codeHtml.includes('<div class="md-codeblock-wrap">'), codeHtml);
    assert.ok(codeHtml.includes('class="md-codeblock-copy"'), codeHtml);
    assert.ok(codeHtml.includes('<pre class="md-codeblock"><code class="language-rust">let x = **y**;</code></pre>'), codeHtml);
    assert.ok(codeHtml.startsWith('Before<div ') && codeHtml.endsWith('</div>After'), codeHtml);

    // Headers (# .. ######) with inline formatting, while #channel stays plain text
    assert.equal(
        renderListToHtml(renderMarkdown('# Main *Title*\n\nBody text\n\n### `Sub` section\nSee #general')),
        '<h1 class="md-heading md-h1">Main <em>Title</em></h1>Body text<h3 class="md-heading md-h3"><code class="md-inline-code">Sub</code> section</h3>See #general'
    );

    // Markdown links (including balanced parentheses in URLs) and XSS rejection
    assert.equal(
        renderListToHtml(renderMarkdown('See [Rust docs](https://en.wikipedia.org/wiki/Rust_(programming_language))')),
        'See <a href="https://en.wikipedia.org/wiki/Rust_(programming_language)" target="_blank" rel="noopener noreferrer">Rust docs</a>'
    );
    const xss = renderListToHtml(renderMarkdown('[click](javascript:alert(1)) and [x](data:text/html,hi)'));
    assert.ok(!xss.includes('<a '), `expected no anchor tag, got: ${xss}`);
    assert.equal(xss, '[click](javascript:alert(1)) and [x](data:text/html,hi)');

    // Bare URLs and custom emojis still work
    assert.equal(
        renderListToHtml(renderMarkdown('Check https://example.com :party:')),
        'Check <a href="https://example.com" target="_blank" rel="noopener noreferrer">https://example.com</a> <img class="emoji-inline" src="https://chat.example.com/emojis/party/image" alt=":party:" title=":party:"></img>'
    );

    // GFM tables with alignment and inline markdown inside cells
    const tableMd = [
        '| Name | Score | Notes |',
        '| :--- | :---: | ---: |',
        '| **Bot** | `100` | [link](https://example.com) |',
    ].join('\n');
    const tableHtml = renderListToHtml(renderMarkdown(tableMd));
    assert.ok(tableHtml.includes('<div class="md-table-wrap"><table class="md-table">'));
    assert.ok(tableHtml.includes('<th style="text-align:left">Name</th>'));
    assert.ok(tableHtml.includes('<th style="text-align:center">Score</th>'));
    assert.ok(tableHtml.includes('<th style="text-align:right">Notes</th>'));
    assert.ok(tableHtml.includes('<td style="text-align:left"><strong>Bot</strong></td>'));
    assert.ok(tableHtml.includes('<td style="text-align:center"><code class="md-inline-code">100</code></td>'));
    assert.ok(tableHtml.includes('<td style="text-align:right"><a href="https://example.com" target="_blank" rel="noopener noreferrer">link</a></td>'));

    // Bot badge rendered for bot user, omitted for human user
    const botMsg = renderMessageItem({
        id: 'm-bot',
        channel_id: 'c-1',
        user_id: 'bot-1',
        content: 'hello',
        created_at: '2026-01-01T00:00:00Z',
    });
    const botHtml = toHtml(botMsg);
    assert.ok(botHtml.includes('<strong>claude-bot</strong><span class="bot-badge">BOT</span>'), `missing bot badge in: ${botHtml}`);

    const humanMsg = renderMessageItem({
        id: 'm-human',
        channel_id: 'c-1',
        user_id: 'human-1',
        content: 'hello',
        created_at: '2026-01-01T00:00:00Z',
    });
    const humanHtml = toHtml(humanMsg);
    assert.ok(!humanHtml.includes('bot-badge'), `unexpected bot badge in: ${humanHtml}`);

    // Slash command filtering and autocomplete keyboard behavior
    const cmds = [
        { name: 'help', description: 'Show help', usage: null, bot_user_id: 'bot-1', bot_username: 'claude-bot' },
        { name: 'model', description: 'Switch model', usage: '<name>', bot_user_id: 'bot-1', bot_username: 'claude-bot' },
        { name: 'new', description: 'New chat', usage: null, bot_user_id: 'bot-1', bot_username: 'claude-bot' },
    ];
    assert.deepEqual(Array.from(filterCommands(cmds, '/'), c => c.name), ['help', 'model', 'new']);
    assert.deepEqual(Array.from(filterCommands(cmds, '/m'), c => c.name), ['model']);
    assert.equal(filterCommands(cmds, '/model sonnet').length, 0);
    assert.equal(filterCommands(cmds, 'hello').length, 0);

    store.channelCommands.set('c-1', cmds);
    const msgInput = domById.get('#msgInput');
    const cmdPopup = domById.get('#commandPopup');

    // Typing "/m" shows popup and Enter completes to "/model " (with trailing space because usage is set)
    msgInput.value = '/m';
    updateCommandAutocomplete();
    assert.equal(cmdPopup.classList.contains('hidden'), false);
    assert.ok(toHtml(cmdPopup).includes('/model'), toHtml(cmdPopup));
    assert.ok(toHtml(cmdPopup).includes('<span class="command-usage"><name></span>'), toHtml(cmdPopup));
    let prevented = false;
    assert.equal(handleCommandKeydown({ key: 'Enter', shiftKey: false, preventDefault() { prevented = true; } }), true);
    assert.equal(prevented, true);
    assert.equal(msgInput.value, '/model ');
    assert.equal(cmdPopup.classList.contains('hidden'), true);

    // Typing exact "/help" (no args) and pressing Enter lets the message send immediately
    msgInput.value = '/help';
    updateCommandAutocomplete();
    assert.equal(cmdPopup.classList.contains('hidden'), false);
    assert.equal(handleCommandKeydown({ key: 'Enter', shiftKey: false, preventDefault() {} }), false);
    assert.equal(cmdPopup.classList.contains('hidden'), true);

    console.log('markdown_frontend.cjs: all assertions passed');
}

run().catch(err => {
    console.error(err);
    process.exit(1);
});
