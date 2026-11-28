// Run: node --experimental-vm-modules tests/paint_frontend.cjs
const fs = require('node:fs');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const { randomUUID } = require('node:crypto');

class Target extends EventTarget {
    constructor() {
        super();
        this.value = '';
        this.classList = { toggle() {} };
    }
    setPointerCapture() {}
    setAttribute() {}
    getBoundingClientRect() { return { left: 0, top: 0, width: 800, height: 400 }; }
    getContext() {
        return {
            setTransform() {}, beginPath() {}, arc() {}, fill() {},
            stroke() {}, moveTo() {}, lineTo() {},
        };
    }
}

const nodes = new Map();
const root = new Target();
root.querySelector = selector => {
    if (!nodes.has(selector)) nodes.set(selector, new Target());
    return nodes.get(selector);
};
root.replaceChildren = () => {};
root.querySelector('.paint-color').value = '#25324a';
root.querySelector('.paint-width').value = '4';
const windowTarget = new Target();
windowTarget.devicePixelRatio = 1;
const documentTarget = new Target();
let timer;
let stopped = false;
let disconnected = false;
let now = 1000;
let instance;
const commands = [];
const context = vm.createContext({
    AbortController,
    crypto: { randomUUID },
    Date: { now: () => now += 50 },
    requestAnimationFrame: () => 1,
    cancelAnimationFrame() {},
    setInterval: callback => { timer = callback; return 1; },
    clearInterval: () => { stopped = true; },
    window: windowTarget,
    document: documentTarget,
    ResizeObserver: class {
        observe() {}
        disconnect() { disconnected = true; }
    },
});
const paintModule = new vm.SourceTextModule(
    fs.readFileSync('frontend/modules/activities/paint.js', 'utf8'),
    { context },
);

function pointer(name, x = 0) {
    const event = new Event(name);
    Object.assign(event, { button: 0, pointerId: 1, clientX: x, clientY: 20 });
    root.querySelector('.paint-surface').dispatchEvent(event);
}

(async () => {
    await paintModule.link(() => {});
    await paintModule.evaluate();
    instance = paintModule.namespace.mount(root, {
        command: async (op, data) => {
            commands.push({ op, data });
            instance.onEvent({ name: op, data });
        },
    });

    pointer('pointerdown');
    for (let i = 1; i < 600; i++) pointer('pointermove', i);
    pointer('pointerup');
    for (let i = 0; i < 6; i++) await timer();
    assert.equal(commands.length, 3);
    assert.deepEqual(commands.map(command => command.data.points.length), [256, 256, 88]);
    assert.deepEqual(commands.map(command => command.data.chunk_index), [0, 1, 2]);
    assert.equal(commands.at(-1).data.done, true);

    pointer('pointerdown');
    windowTarget.dispatchEvent(new Event('blur'));
    await timer();
    assert.equal(commands.at(-1).data.done, true, 'blur finishes stroke');
    pointer('pointerdown');
    root.dispatchEvent(new Event('activity-hide'));
    await timer();
    assert.equal(commands.at(-1).data.done, true, 'panel close finishes stroke');

    const before = commands.length;
    instance.dispose();
    pointer('pointerdown');
    pointer('pointerup');
    await timer();
    assert.equal(commands.length, before, 'disposed canvas sends no commands');
    assert.equal(stopped, true, 'dispose stops chunk timer');
    assert.equal(disconnected, true, 'dispose disconnects resize observer');
    console.log('Paint chunk bounds/order, close/blur finalization, and disposal checks passed');
})().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
