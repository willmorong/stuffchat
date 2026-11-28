// Run: node --experimental-vm-modules tests/activities_frontend.cjs
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const { randomUUID } = require('node:crypto');

const elements = new Map();
function $(selector) {
    if (!elements.has(selector)) {
        elements.set(selector, {
            disabled: false,
            textContent: '',
            classList: { add() {}, remove() {}, toggle() {}, contains() { return true; } },
            replaceChildren() {},
            dispatchEvent() {},
        });
    }
    return elements.get(selector);
}

const sent = [];
const states = [];
const events = [];
let disposed = 0;
let api;
const store = {
    user: { id: 'user' },
    sessionId: 'session',
    ws: { readyState: 1, send: text => sent.push(JSON.parse(text)) },
};
const context = vm.createContext({
    store,
    $,
    crypto: { randomUUID },
    Event,
    setTimeout,
    clearTimeout,
    document: { addEventListener() {} },
    capture: ctx => { api = ctx; },
    states,
    events,
    dispose: () => disposed++,
});
const dependencies = new vm.SourceTextModule(`
    export const store = globalThis.store;
    export const $ = globalThis.$;
`, { context });
const paint = new vm.SourceTextModule(`
    export function mount(root, ctx) {
        capture(ctx);
        return {
            onState: state => states.push(state),
            onEvent: event => events.push(event),
            dispose,
        };
    }
`, { context });
let delayed = false;
let resume;
const managerModule = new vm.SourceTextModule(
    fs.readFileSync('frontend/modules/activities/index.js', 'utf8'),
    {
        context,
        importModuleDynamically: async () => {
            if (delayed) await new Promise(resolve => { resume = resolve; });
            return paint;
        },
    },
);
const flush = () => new Promise(resolve => setImmediate(resolve));

function state(call, activity, revision, joined = false) {
    return {
        type: 'activity_state',
        channel_id: 'channel',
        call_id: call,
        joined,
        active: activity ? {
            activity_id: activity,
            kind: 'paint',
            revision,
            state: { strokes: [] },
        } : null,
    };
}

function event(call, base, revision) {
    return {
        type: 'activity_event',
        channel_id: 'channel',
        call_id: call,
        activity_id: 'activity',
        base_revision: base,
        revision,
    };
}

(async () => {
    await dependencies.link(() => {});
    await dependencies.evaluate();
    await paint.link(() => {});
    await paint.evaluate();
    await managerModule.link(() => dependencies);
    await managerModule.evaluate();
    const manager = managerModule.namespace.activities;
    function succeed(request) {
        manager.handle({
            type: 'activity_result',
            channel_id: 'channel',
            call_id: request.call_id,
            request_id: request.request_id,
            ok: true,
        });
    }

    manager.beginJoin('channel');
    manager.handle(state('old-call', 'old-activity', 99));
    assert.equal($('#btnActivities').disabled, true, 'ignore queued state before accepted join');
    manager.handle(state('call', 'activity', 0, true));
    await flush();
    assert.equal(states.length, 1, 'mount joined activity');
    assert.equal(sent.at(-1).op, 'sync', 'sync after lazy mount');
    succeed(sent.at(-1));
    await flush();

    manager.handle(event('other', 0, 1));
    assert.equal(events.length, 0, 'ignore old call events');
    manager.handle(event('call', 0, 1));
    assert.equal(events.length, 1);
    manager.handle(state('call', 'activity', 0));
    assert.equal(states.length, 1, 'ignore older snapshots');

    const before = sent.length;
    manager.handle(event('call', 3, 4));
    assert.equal(sent.length, before + 1, 'revision gap requests sync');
    succeed(sent.at(-1));
    await flush();
    manager.handle(state('call', 'activity', 4));
    assert.equal(states.length, 2);

    const oldApi = api;
    const pending = oldApi.command('paint.clear', {});
    manager.reset();
    await assert.rejects(pending, /disconnected/);
    assert.equal(disposed, 1, 'dispose on socket loss');
    manager.beginJoin('channel');
    manager.handle(state('new-call', 'new-activity', 0, true));
    await flush();
    succeed(sent.at(-1));
    await flush();
    await assert.rejects(
        oldApi.command('paint.clear', {}),
        /no longer connected/,
        'stale facade cannot mutate replacement',
    );
    manager.reset();
    await flush();

    delayed = true;
    const stateCount = states.length;
    manager.beginJoin('channel');
    manager.handle(state('late-call', 'late-activity', 0, true));
    await flush();
    manager.reset();
    resume();
    await flush();
    assert.equal(states.length, stateCount, 'discard module loading after disposal');
    console.log('Activities lifecycle, ordering, sync, pending rejection, and stale facade checks passed');
})().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
