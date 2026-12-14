const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const path = require('node:path');
const { step, resting } = require('../ui/spring');
test('content spring overshoots and settles at different refresh rates', () => {
  for (const fps of [30, 60, 144]) {
    const state = { x: -35, y: 15, vx: 0, vy: 0 };
    let crossed = false;
    for (let i = 0; i < fps * 4; i++) {
      step(state, 1 / fps);
      if (state.x > 0) crossed = true;
    }
    assert.ok(crossed);
    assert.ok(resting(state));
  }
});
test('exact spring produces the same position at 60, 120 and 144 Hz', () => {
  const samples = [60, 120, 144].map((fps) => {
    const state = { x: -8, y: 3, vx: 10, vy: 0 };
    for (let i = 0; i < fps / 2; i++) step(state, 1 / fps);
    return state;
  });
  for (const sample of samples.slice(1)) {
    assert.ok(Math.abs(sample.x - samples[0].x) < 1e-10);
    assert.ok(Math.abs(sample.vx - samples[0].vx) < 1e-10);
  }
});
test('motion is opt in and performance mode stops scheduling and clears controls', () => {
  let onMotion,
    onChange,
    next = 0,
    cancelled = false;
  const root = { dataset: { performance: 'false', dragEffects: 'false' } };
  let removed = false;
  const button = {
    isConnected: true,
    getClientRects: () => [{}],
    closest: () => null,
    style: {
      removeProperty() {
        removed = true;
      },
    },
    classList: { add() {}, remove() {} },
  };
  const reduced = { matches: false, addEventListener() {} };
  const win = {
    bili: {
      onWindowMotion(fn) {
        onMotion = fn;
      },
    },
    addEventListener(_, fn) {
      onChange = fn;
    },
  };
  const context = vm.createContext({
    window: win,
    document: { documentElement: root, querySelectorAll: () => [button] },
    performance: { now: () => 1 },
    matchMedia: () => reduced,
    PikuSpring: { step, resting },
    requestAnimationFrame() {
      return ++next;
    },
    cancelAnimationFrame() {
      cancelled = true;
    },
  });
  vm.runInContext(fs.readFileSync(path.join(__dirname, '../ui/motion.js'), 'utf8'), context);
  onMotion({ dx: 30, dy: 20 });
  assert.equal(next, 0);
  root.dataset.dragEffects = 'true';
  onMotion({ dx: 30, dy: 20 });
  assert.equal(next, 1);
  root.dataset.performance = 'true';
  onChange();
  assert.ok(cancelled);
  assert.ok(removed);
  onMotion({ dx: 40, dy: 40 });
  assert.equal(next, 1);
});
