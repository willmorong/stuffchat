export function mount(root, ctx) {
    root.innerHTML = `
        <div class="activity-toolbar">
            <label>Color <input class="paint-color" type="color" value="#25324a"></label>
            <label>Width <input class="paint-width" type="range" min="1" max="30" value="4"></label>
            <button class="button paint-pan" aria-pressed="false">Pan</button>
            <button class="button paint-home">Reset view</button>
            <button class="button danger paint-clear">Clear</button>
        </div>
        <div class="paint-surface"><canvas aria-label="Shared drawing canvas"></canvas><canvas class="paint-overlay" aria-hidden="true"></canvas></div>
        <div class="paint-help">Draw with the pen. Scroll to zoom; use Pan or the middle mouse button to move.</div>
        <div class="paint-error" role="status"></div>`;
    const canvas = root.querySelector('canvas');
    const overlay = root.querySelector('.paint-overlay');
    const surface = root.querySelector('.paint-surface');
    const color = root.querySelector('.paint-color');
    const width = root.querySelector('.paint-width');
    const error = root.querySelector('.paint-error');
    const panButton = root.querySelector('.paint-pan');
    const listeners = new AbortController();
    let strokes = [];
    let optimistic = [];
    let queue = [];
    let drawing = null;
    let dragging = null;
    let pan = false;
    let disposed = false;
    let frame = null;
    let zoom = 1;
    let offset = [0, 0];
    let lastSent = 0;
    let sending = false;

    function redraw() {
        if (frame !== null || disposed) return;
        frame = requestAnimationFrame(() => {
            frame = null;
            const rect = surface.getBoundingClientRect();
            const ratio = window.devicePixelRatio || 1;
            for (const [target, items] of [[canvas, strokes], [overlay, optimistic]]) {
                target.width = Math.round(rect.width * ratio);
                target.height = Math.round(rect.height * ratio);
                const context = target.getContext('2d');
                context.setTransform(ratio * zoom, 0, 0, ratio * zoom, ratio * offset[0], ratio * offset[1]);
                context.lineCap = context.lineJoin = 'round';
                for (const stroke of items) {
                    let points = stroke.points;
                    if (target === overlay && stroke.chunk_index > 0) {
                        const canonical = strokes.find(s => s.stroke_id === stroke.stroke_id);
                        const previous = optimistic.filter(s => s.stroke_id === stroke.stroke_id && s.chunk_index < stroke.chunk_index).at(-1);
                        const tail = previous?.points.at(-1) || canonical?.points.at(-1);
                        if (tail) points = [tail, ...points];
                    }
                    if (!points.length) continue;
                    context.strokeStyle = context.fillStyle = stroke.color;
                    context.lineWidth = stroke.width;
                    if (points.length === 1) {
                        context.beginPath();
                        context.arc(points[0][0], points[0][1], stroke.width / 2, 0, Math.PI * 2);
                        context.fill();
                    } else {
                        context.beginPath();
                        context.moveTo(...points[0]);
                        for (let i = 1; i < points.length; i++) context.lineTo(...points[i]);
                        context.stroke();
                    }
                }
            }
        });
    }

    function position(event) {
        const rect = surface.getBoundingClientRect();
        return [(event.clientX - rect.left - offset[0]) / zoom, (event.clientY - rect.top - offset[1]) / zoom];
    }

    function newChunk(stroke) {
        const chunk = { stroke_id: stroke.stroke_id, chunk_index: stroke.next++, color: stroke.color, width: stroke.width, points: [], done: false };
        optimistic.push(chunk);
        return chunk;
    }

    function flush(done = false) {
        if (!drawing) return;
        const chunk = drawing.chunk;
        if (chunk.points.length || done) {
            chunk.done = done;
            queue.push(chunk);
            if (!done) drawing.chunk = newChunk(drawing);
        }
        if (done) drawing = null;
        redraw();
    }

    function finish() {
        flush(true);
        dragging = null;
    }

    async function sendNext() {
        if (disposed || sending || Date.now() - lastSent < 40) return;
        if (drawing?.chunk.points.length) flush();
        const chunk = queue.shift();
        if (!chunk) return;
        lastSent = Date.now();
        sending = true;
        try { await ctx.command('paint.stroke', chunk); }
        catch (failure) {
            if (disposed) return;
            // Later chunks cannot be valid if an earlier one was rejected.
            queue = queue.filter(s => s.stroke_id !== chunk.stroke_id);
            optimistic = optimistic.filter(s => s.stroke_id !== chunk.stroke_id);
            if (drawing?.stroke_id === chunk.stroke_id) drawing = null;
            error.textContent = failure.message;
            redraw();
        } finally { sending = false; }
    }
    const timer = setInterval(sendNext, 40);

    surface.addEventListener('pointerdown', event => {
        if (drawing || dragging || ![0, 1].includes(event.button)) return;
        event.preventDefault();
        surface.setPointerCapture(event.pointerId);
        if (pan || event.button === 1) dragging = { id: event.pointerId, x: event.clientX, y: event.clientY };
        else {
            // Bound unsent local work too, e.g. while the connection is slow.
            if (optimistic.reduce((count, chunk) => count + chunk.points.length, 0) >= 2048) return;
            drawing = { stroke_id: crypto.randomUUID(), next: 0, color: color.value, width: Number(width.value), pointerId: event.pointerId };
            drawing.chunk = newChunk(drawing);
            drawing.chunk.points.push(position(event));
            error.textContent = '';
            redraw();
        }
    }, { signal: listeners.signal });
    surface.addEventListener('pointermove', event => {
        if (dragging?.id === event.pointerId) {
            offset[0] += event.clientX - dragging.x;
            offset[1] += event.clientY - dragging.y;
            dragging.x = event.clientX;
            dragging.y = event.clientY;
        } else if (drawing?.pointerId === event.pointerId) {
            if (optimistic.reduce((count, chunk) => count + chunk.points.length, 0) >= 2048) { finish(); return; }
            drawing.chunk.points.push(position(event));
            if (drawing.chunk.points.length >= 256) flush();
        } else return;
        redraw();
    }, { signal: listeners.signal });
    for (const name of ['pointerup', 'pointercancel', 'lostpointercapture']) {
        surface.addEventListener(name, event => {
            if (drawing?.pointerId === event.pointerId || dragging?.id === event.pointerId) finish();
        }, { signal: listeners.signal });
    }
    surface.addEventListener('wheel', event => {
        event.preventDefault();
        const world = position(event);
        const nextZoom = Math.max(0.1, Math.min(8, zoom * Math.exp(-event.deltaY * 0.001)));
        offset[0] += world[0] * (zoom - nextZoom);
        offset[1] += world[1] * (zoom - nextZoom);
        zoom = nextZoom;
        redraw();
    }, { passive: false, signal: listeners.signal });
    window.addEventListener('blur', finish, { signal: listeners.signal });
    document.addEventListener('visibilitychange', () => { if (document.hidden) finish(); }, { signal: listeners.signal });
    root.addEventListener('activity-hide', finish, { signal: listeners.signal });
    panButton.onclick = () => {
        finish();
        pan = !pan;
        panButton.setAttribute('aria-pressed', String(pan));
        surface.classList.toggle('panning', pan);
    };
    root.querySelector('.paint-home').onclick = () => { offset = [0, 0]; zoom = 1; redraw(); };
    root.querySelector('.paint-clear').onclick = () => {
        drawing = null;
        queue = optimistic = [];
        ctx.command('paint.clear', {}).catch(failure => { if (!disposed) error.textContent = failure.message; });
        redraw();
    };
    const observer = new ResizeObserver(redraw);
    observer.observe(surface);

    return {
        onState(snapshot) {
            strokes = snapshot.state.strokes.map(stroke => ({ ...stroke, points: [...stroke.points] }));
            // A full snapshot resolves uncertainty; don't replay local commands.
            drawing = null;
            queue = [];
            optimistic = [];
            redraw();
        },
        onEvent(event) {
            if (event.name !== 'paint.stroke') return;
            const chunk = event.data;
            let stroke = strokes.find(item => item.stroke_id === chunk.stroke_id);
            if (!stroke) { stroke = { ...chunk, points: [] }; strokes.push(stroke); }
            stroke.points.push(...chunk.points);
            stroke.done = chunk.done;
            optimistic = optimistic.filter(item => item.stroke_id !== chunk.stroke_id || item.chunk_index !== chunk.chunk_index);
            redraw();
        },
        dispose() {
            disposed = true;
            clearInterval(timer);
            if (frame !== null) cancelAnimationFrame(frame);
            observer.disconnect();
            listeners.abort();
            drawing = null;
            queue = optimistic = strokes = [];
            root.replaceChildren();
        },
    };
}
