import { store } from '../store.js';
import { $ } from '../utils.js';

const registry = { paint: () => import('./paint.js'), pong: () => import('./pong.js') };
const names = { paint: 'Paint', pong: 'Pong' };
let channelId = null;
let callId = null;
let awaitingJoin = false;
let active = null;
let instance = null;
let inputFacade = null;
let generation = 0;
let syncing = false;
const pending = new Map();

function showError(error) {
    $('#activityError').textContent = error?.message || 'Activity request failed.';
}

function render() {
    $('#btnActivities').disabled = !callId;
    $('#btnActivities').classList.toggle('own', !!active);
    $('#activityStatus').textContent = active ? `${names[active.kind] || active.kind} is active` : 'Start an activity for everyone in this call.';
    $('#btnStartActivity').disabled = !callId || !!active;
    $('#activityKind').disabled = !callId || !!active;
    $('#btnOpenActivity').disabled = !active;
    $('#btnStopActivity').disabled = !active;
}

function command(op, data = {}, scope = { channelId, callId, activityId: active?.activity_id }) {
    if (!scope.callId || scope.callId !== callId || scope.channelId !== channelId ||
        (op !== 'start' && op !== 'sync' && scope.activityId !== active?.activity_id) ||
        !store.ws || store.ws.readyState !== 1) {
        return Promise.reject(new Error('This activity is no longer connected.'));
    }
    const requestId = crypto.randomUUID();
    const message = {
        type: 'activity_command', channel_id: scope.channelId, call_id: scope.callId,
        request_id: requestId, op, data,
    };
    if (op !== 'start' && op !== 'sync') message.activity_id = scope.activityId;
    return new Promise((resolve, reject) => {
        const timeout = setTimeout(() => {
            pending.delete(requestId);
            reject(new Error('Activity response timed out. Reopen the activity to sync.'));
        }, 10000);
        pending.set(requestId, { resolve, reject, timeout });
        try { store.ws.send(JSON.stringify(message)); }
        catch (error) { clearTimeout(timeout); pending.delete(requestId); reject(error); }
    });
}

function createInput(scope) {
    const sequences = new Map();
    const queued = new Map();
    let lastSent = -Infinity;
    let timer = null;
    let disposed = false;

    function valid(slot, leaseId) {
        const owner = active?.slots?.[slot];
        return !disposed && scope.callId === callId && scope.channelId === channelId &&
            scope.activityId === active?.activity_id && owner?.lease_id === leaseId &&
            owner.session_id === store.sessionId && owner.user_id === store.user?.id &&
            store.ws?.readyState === 1;
    }

    function flush() {
        timer = null;
        for (const [slot, sample] of queued) {
            queued.delete(slot);
            if (!valid(slot, sample.leaseId)) continue;
            const seq = (sequences.get(sample.leaseId) || 0) + 1;
            sequences.set(sample.leaseId, seq);
            lastSent = Date.now();
            store.ws.send(JSON.stringify({
                type: 'activity_input', channel_id: scope.channelId, call_id: scope.callId,
                activity_id: scope.activityId, slot, lease_id: sample.leaseId, seq, data: sample.data,
            }));
            break;
        }
        if (queued.size) timer = setTimeout(flush, 34);
    }

    return {
        send(slot, leaseId, data) {
            if (!valid(slot, leaseId)) return;
            queued.set(slot, { leaseId, data });
            if (timer === null) {
                const delay = 34 - (Date.now() - lastSent);
                if (delay <= 0) flush();
                else timer = setTimeout(flush, delay);
            }
        },
        dispose() {
            disposed = true;
            clearTimeout(timer);
            queued.clear();
        },
    };
}

function sync() {
    if (syncing || !callId) return;
    syncing = true;
    command('sync').catch(showError).finally(() => { syncing = false; });
}

function disposeInstance() {
    generation++;
    instance?.dispose();
    inputFacade?.dispose();
    inputFacade = null;
    instance = null;
    $('#activityRoot').replaceChildren();
}

async function mount() {
    if (!active || instance || !registry[active.kind]) return;
    const token = ++generation;
    const scope = { channelId, callId, activityId: active.activity_id };
    try {
        const module = await registry[active.kind]();
        if (token !== generation || scope.callId !== callId || scope.activityId !== active?.activity_id) return;
        inputFacade = createInput(scope);
        instance = module.mount($('#activityRoot'), {
            isVisible: () => !$('#activitiesModal').classList.contains('hidden'),
            input: inputFacade.send,
            self: { user_id: store.user?.id, session_id: store.sessionId },
            command: (op, data) => command(op, data, scope),
        });
        instance.onState(active);
        // Events may have arrived while the module was loading.
        sync();
    } catch (error) { if (token === generation) showError(error); }
}

function open() {
    $('#activitiesModal').classList.remove('hidden');
    $('#activityError').textContent = '';
    $('#activityRoot').dispatchEvent(new Event('activity-show'));
    mount();
    sync();
}

function close() {
    $('#activityRoot').dispatchEvent(new Event('activity-hide'));
    $('#activitiesModal').classList.add('hidden');
}

function reset() {
    close();
    disposeInstance();
    channelId = callId = active = null;
    awaitingJoin = syncing = false;
    for (const request of pending.values()) {
        clearTimeout(request.timeout);
        request.reject(new Error('The call disconnected.'));
    }
    pending.clear();
    $('#activityError').textContent = '';
    render();
}

function handle(message) {
    if (message.channel_id !== channelId) return;
    if (awaitingJoin && (message.type !== 'activity_state' || !message.joined)) return;
    if (message.type === 'activity_state' && awaitingJoin) {
        callId = message.call_id;
        awaitingJoin = false;
    }
    if (!callId || message.call_id !== callId) return;
    if (message.type === 'activity_result') {
        const request = pending.get(message.request_id);
        if (!request) return;
        pending.delete(message.request_id);
        clearTimeout(request.timeout);
        if (message.ok) request.resolve();
        else request.reject(Object.assign(new Error(message.error?.message || 'Activity request failed.'), { code: message.error?.code }));
    } else if (message.type === 'activity_state') {
        const next = message.active;
        if (next && next.activity_id === active?.activity_id && next.revision < active.revision) return;
        if (next?.activity_id !== active?.activity_id) disposeInstance();
        active = next;
        if (instance && active) instance.onState(active);
        else if (active) mount();
        render();
    } else if (message.type === 'activity_event') {
        if (!active || message.activity_id !== active.activity_id) return;
        if (message.revision <= active.revision) return;
        if (message.base_revision !== active.revision) { sync(); return; }
        active = { ...active, revision: message.revision };
        if (instance) instance.onEvent(message);
        else sync();
    }
}

$('#btnActivities').onclick = open;
$('#btnCloseActivities').onclick = close;
$('#activitiesModal .modal-backdrop').onclick = close;
$('#btnOpenActivity').onclick = open;
$('#btnStartActivity').onclick = () => command('start', { kind: $('#activityKind').value, config: {} }).catch(showError);
$('#btnStopActivity').onclick = () => command('stop').catch(showError);
document.addEventListener('keydown', event => {
    if (event.key === 'Escape' && !$('#activitiesModal').classList.contains('hidden')) close();
});
render();

export const activities = {
    beginJoin(channel) { reset(); channelId = channel; awaitingJoin = true; },
    reset,
    handle,
};
