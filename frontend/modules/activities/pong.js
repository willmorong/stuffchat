export function mount(root, ctx) {
    root.innerHTML = `
        <div class="activity-toolbar">
            <button class="button pong-left">Join left</button>
            <button class="button pong-right">Join right</button>
            <button class="button pong-reset">Reset game</button>
            <span class="pong-status" role="status"></span>
        </div>
        <canvas class="pong-canvas" tabindex="0" aria-label="Pong court. Use W and S or the up and down arrows to move."></canvas>
        <div class="activity-toolbar pong-controls">
            <button class="button pong-up" aria-label="Move paddle up">↑</button>
            <button class="button pong-down" aria-label="Move paddle down">↓</button>
            <span class="paint-help">First to 5 wins. Use W/S, arrow keys, or the buttons to move.</span>
        </div>
        <div class="pong-error" role="status"></div>`;
    const canvas = root.querySelector('canvas');
    const context = canvas.getContext('2d');
    const status = root.querySelector('.pong-status');
    const error = root.querySelector('.pong-error');
    const listeners = new AbortController();
    const keys = new Set();
    let snapshot = null;
    let previous = null;
    let receivedAt = 0;
    let touchAxis = 0;
    let axis = 0;
    let visible = ctx.isVisible();
    let focused = document.hasFocus();
    let disposed = false;
    let frame = null;

    function ownedSlots() {
        return Object.entries(snapshot?.slots || {}).filter(([, owner]) =>
            owner?.user_id === ctx.self.user_id && owner.session_id === ctx.self.session_id);
    }

    function controlling() {
        return visible && focused && !document.hidden && !disposed;
    }

    function send() {
        for (const [slot, owner] of ownedSlots()) ctx.input(slot, owner.lease_id, { axis });
    }

    function updateInput() {
        const next = controlling() ? touchAxis ||
            (Number(keys.has('ArrowDown') || keys.has('s')) - Number(keys.has('ArrowUp') || keys.has('w'))) : 0;
        if (next !== axis) { axis = next; send(); }
    }

    function neutralize() {
        keys.clear();
        touchAxis = axis = 0;
        send();
    }

    function command(op, data = {}) {
        error.textContent = '';
        ctx.command(op, data).catch(failure => { if (!disposed) error.textContent = failure.message; });
    }

    function release() {
        neutralize();
        for (const [slot, owner] of ownedSlots()) command('release', { slot, lease_id: owner.lease_id });
    }

    for (const slot of ['left', 'right']) {
        root.querySelector(`.pong-${slot}`).onclick = () => {
            const owner = snapshot?.slots[slot];
            if (owner?.session_id === ctx.self.session_id && owner.user_id === ctx.self.user_id) {
                neutralize();
                command('release', { slot, lease_id: owner.lease_id });
            } else command('claim', { slot });
            canvas.focus();
        };
    }
    root.querySelector('.pong-reset').onclick = () => command('pong.reset');

    for (const type of ['keydown', 'keyup']) {
        document.addEventListener(type, event => {
            const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
            if (!controlling() || !ownedSlots().length || !['ArrowUp', 'ArrowDown', 'w', 's'].includes(key)) return;
            if (event.target.closest?.('input, textarea, select, [contenteditable="true"]')) return;
            event.preventDefault();
            if (type === 'keydown') keys.add(key);
            else keys.delete(key);
            updateInput();
        }, { signal: listeners.signal });
    }
    for (const [name, direction] of [['up', -1], ['down', 1]]) {
        const button = root.querySelector(`.pong-${name}`);
        button.addEventListener('pointerdown', event => {
            if (!controlling() || !ownedSlots().length) return;
            event.preventDefault();
            button.setPointerCapture(event.pointerId);
            touchAxis = direction;
            updateInput();
        }, { signal: listeners.signal });
        for (const type of ['pointerup', 'pointercancel', 'lostpointercapture']) {
            button.addEventListener(type, () => { touchAxis = 0; updateInput(); }, { signal: listeners.signal });
        }
    }
    window.addEventListener('blur', () => { focused = false; neutralize(); }, { signal: listeners.signal });
    window.addEventListener('focus', () => { focused = true; }, { signal: listeners.signal });
    document.addEventListener('visibilitychange', () => { if (document.hidden) neutralize(); }, { signal: listeners.signal });
    root.addEventListener('activity-hide', () => { visible = false; release(); }, { signal: listeners.signal });
    root.addEventListener('activity-show', () => { visible = true; }, { signal: listeners.signal });
    const timer = setInterval(() => { if (controlling()) send(); }, 100);

    function draw(now) {
        frame = null;
        if (disposed) return;
        if (visible && snapshot) {
            const state = snapshot.state;
            const from = previous || state;
            const amount = Math.min(1, Math.max(0, (now - receivedAt) / 50));
            const lerp = (a, b) => a + (b - a) * amount;
            const ratio = window.devicePixelRatio || 1;
            const rect = canvas.getBoundingClientRect();
            const width = Math.round(rect.width * ratio);
            const height = Math.round(rect.height * ratio);
            if (canvas.width !== width || canvas.height !== height) { canvas.width = width; canvas.height = height; }
            context.clearRect(0, 0, width, height);
            context.fillStyle = '#a8b3c7';
            for (let y = 0; y < height; y += height / 15) context.fillRect(width / 2 - 1, y, 2, height / 30);
            context.fillStyle = '#f4f7ff';
            for (const slot of ['left', 'right']) {
                const x = slot === 'left' ? 0.04 : 0.96;
                const y = lerp(from.paddles[slot], state.paddles[slot]);
                context.fillRect((x - 0.0075) * width, (y - 0.09) * height, 0.015 * width, 0.18 * height);
            }
            context.beginPath();
            context.arc(lerp(from.ball.x, state.ball.x) * width, lerp(from.ball.y, state.ball.y) * height, height * 0.012, 0, Math.PI * 2);
            context.fill();
            context.font = `${Math.max(16, height * 0.08)}px sans-serif`;
            context.textAlign = 'center';
            context.fillText(state.score.left, width * 0.4, height * 0.13);
            context.fillText(state.score.right, width * 0.6, height * 0.13);
        }
        frame = requestAnimationFrame(draw);
    }
    frame = requestAnimationFrame(draw);

    return {
        onState(next) {
            const oldLeases = ownedSlots().map(([, owner]) => owner.lease_id).join(',');
            previous = snapshot?.state || null;
            snapshot = next;
            receivedAt = performance.now();
            if (oldLeases !== ownedSlots().map(([, owner]) => owner.lease_id).join(',')) neutralize();
            for (const slot of ['left', 'right']) {
                const owner = next.slots[slot];
                const mine = owner?.session_id === ctx.self.session_id && owner.user_id === ctx.self.user_id;
                const button = root.querySelector(`.pong-${slot}`);
                button.textContent = mine ? `Leave ${slot}` : owner ? `${slot === 'left' ? 'Left' : 'Right'} occupied` : `Join ${slot}`;
                button.disabled = !!owner && !mine;
            }
            status.textContent = next.state.status === 'waiting' ? 'Waiting for two players' :
                next.state.status === 'finished' ? `${next.state.score.left >= 5 ? 'Left' : 'Right'} wins!` : 'Playing';
        },
        onEvent() {},
        dispose() {
            release();
            disposed = true;
            clearInterval(timer);
            cancelAnimationFrame(frame);
            listeners.abort();
            root.replaceChildren();
        },
    };
}
