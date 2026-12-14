const { test } = require('node:test'),
  assert = require('node:assert/strict');
const { createBatchView, createBatchModel } = require('../ui/batch');
const tick = () => new Promise(setImmediate);
function fixture(onSaved) {
  const { nodes, document } = require('./fixtures').dom();
  const calls = [];
  let observe;
  const api = {
    settings: async () => ({ downloadDir: 'C:/test' }),
    batchState: async () => ({ revision: 0, concurrency: 1, paused: true, tasks: [] }),
    cancelAndDelete: async (id) => calls.push(['cancel', id]),
    reveal: async (file) => calls.push(['reveal', file]),
  };
  const view = createBatchView(
    document,
    api,
    {
      onState: (fn) => {
        observe = fn;
      },
    },
    () => 'C:/test',
    () => {},
    onSaved,
  );
  return {
    nodes,
    calls,
    view,
    api,
    event: (task) =>
      observe({
        source: 'batch',
        title: task.taskId,
        platform: 'youtube',
        state: 'downloading',
        label: '正在下载',
        progress: 0,
        speed: 0,
        revision: 1,
        ...task,
      }),
  };
}
test('three real batch row renderers maintain separate progress, errors and output actions', async () => {
  const f = fixture();
  await tick();
  f.event({ taskId: 'a', progress: 10 });
  f.event({ taskId: 'b', progress: 20 });
  f.event({ taskId: 'c', progress: 30 });
  const rows = f.nodes.get('batchList').children;
  assert.deepEqual(
    rows.map((row) => row.children[2].value),
    [10, 20, 30],
  );
  await rows[0].children[5].children[0].onclick();
  assert.deepEqual(f.calls, [['cancel', 'a']]);
  assert.equal(rows[1].children[5].children[0].disabled, false);
  f.event({ taskId: 'b', state: 'completed', file: 'C:/test/b.mp4', progress: 100, revision: 2 });
  await rows[1].children[5].children[1].onclick();
  assert.deepEqual(f.calls.at(-1), ['reveal', 'C:/test/b.mp4']);
  f.event({ taskId: 'b', progress: 55, revision: 1 });
  assert.equal(rows[1].children[2].value, 100);
  assert.equal(rows[0].children[2].value, 10);
  f.event({ taskId: 'c', state: 'failed', error: 'source failed', revision: 3 });
  assert.equal(rows[2].children[6].hidden, false);
  assert.equal(rows[2].children[6].children[1].textContent, 'source failed');
  assert.match(f.nodes.get('batchSummary').textContent, /完成 1 · 失败 1/);
});
test('batch snapshot hydration ignores stale task revisions and paused scheduling is explicit', async () => {
  const f = fixture();
  await tick();
  f.event({ taskId: 'a', progress: 40, revision: 5 });
  f.view.apply({
    revision: 2,
    concurrency: 3,
    paused: true,
    tasks: [{ source: 'batch', taskId: 'a', revision: 2, state: 'queued', progress: 0 }],
  });
  assert.equal(f.nodes.get('batchList').children[0].children[2].value, 40);
  assert.match(f.nodes.get('batchScheduling').textContent, /进行中的任务会继续/);
  assert.equal(f.nodes.get('batchConcurrency').value, '3');
});
test('lowering concurrency mid-run explains that active tasks continue and cleanup warnings stay on completed rows', async () => {
  const f = fixture();
  await tick();
  f.view.apply({ revision: 0, concurrency: 3, paused: false, tasks: [] });
  for (const taskId of ['a', 'b', 'c']) f.event({ taskId });
  assert.doesNotMatch(f.nodes.get('batchScheduling').textContent, /当前 3 项/);
  f.view.apply({ revision: 2, concurrency: 1, paused: false, tasks: [] });
  assert.match(f.nodes.get('batchScheduling').textContent, /同时处理最多 1 项，当前 3 项继续处理/);
  f.event({
    taskId: 'a',
    state: 'completed',
    file: 'C:/test/a.mp4',
    error: '当前任务文件清理失败：busy',
    progress: 100,
    revision: 3,
  });
  const row = f.nodes.get('batchList').children[0];
  assert.equal(row.children[6].hidden, false);
  assert.equal(row.children[6].children[0].textContent, '保存提示');
  assert.match(f.nodes.get('batchSummary').textContent, /完成 1 · 失败 0/);
});
test('adding links reports resubmitted failed or cancelled links separately from duplicates', async () => {
  const f = fixture();
  await tick();
  const api = f.api;
  api.batchAdd = async () => ({
    added: ['n1', 'n2'],
    duplicates: [{ line: 3 }],
    invalid: [],
    resubmitted: [{ line: 1 }, { line: 2 }],
  });
  await f.nodes.get('batchAdd').onclick();
  assert.equal(f.nodes.get('batchMessage').textContent, '已加入 2 项 · 重新加入 2 项 · 跳过重复 1 项');
});
test('clearing a finished queue prevents late events from resurrecting removed rows', async () => {
  const f = fixture();
  await tick();
  f.event({ taskId: 'old', state: 'completed', progress: 100, revision: 5 });
  f.view.apply({ revision: 6, concurrency: 1, paused: true, tasks: [] }, true);
  assert.equal(f.nodes.get('batchList').children.length, 0);
  f.event({ taskId: 'old', state: 'completed', progress: 100, revision: 5 });
  assert.equal(f.nodes.get('batchList').children.length, 0);
  f.event({ taskId: 'new', revision: 7 });
  assert.equal(f.nodes.get('batchList').children.length, 1);
  assert.equal(f.view.model.tasks.has('old'), false);
});
test('batch rows show downloaded size when the total is still unknown', async () => {
  const f = fixture();
  await tick();
  f.event({ taskId: 'hls', received: 52428800, total: 0, speed: 2097152 });
  const row = f.nodes.get('batchList').children[0];
  assert.equal(row.children[3].textContent, '正在下载 · 已下载50.0 MB · 2.0MB/s');
  f.event({ taskId: 'hls', received: 52428800, total: 104857600, progress: 50, revision: 2 });
  assert.equal(row.children[3].textContent, '正在下载 · 50.0%');
});

test('a snapshot arriving before completion events invalidates history once for the entire snapshot', async () => {
  let changes = 0;
  const f = fixture(() => changes++);
  await tick();
  const tasks = ['one', 'two'].map((taskId) => ({
    taskId,
    source: 'batch',
    state: 'completed',
    revision: 6,
    progress: 100,
  }));
  f.view.apply({ revision: 6, concurrency: 2, paused: false, tasks });
  for (const task of tasks) f.event(task);
  assert.equal(changes, 1);
});

test('summary updates in place without traversing existing tasks', () => {
  const model = createBatchModel();
  function write(i, state, revision, progress = 0) {
    return model.update({ taskId: String(i), source: 'batch', state, progress, revision });
  }
  for (let i = 0; i < 300; i++) write(i, 'queued', i);
  assert.equal(model.started, false);
  model.tasks.values = () => {
    throw Error('unexpected queue traversal');
  };
  write(1, 'downloading', 301, 32.5);
  write(2, 'parsing', 302);
  write(3, 'merging', 303, 75);
  assert.equal(model.active, 3);
  write(1, 'completed', 304);
  write(2, 'failed', 305);
  write(3, 'cancelled', 306);
  write(4, 'skipped', 307);
  write(5, 'downloading', 308, 50);
  assert.equal(write(5, 'queued', 307), false);
  assert.equal(
    model.update({ source: 'single', taskId: '5', revision: 999, state: 'completed' }),
    false,
  );
  assert.equal(model.started, true);
  assert.equal(model.active, 1);
  assert.deepEqual(model.summary(), {
    total: 300,
    completed: 1,
    failed: 1,
    cancelled: 1,
    skipped: 1,
    pending: 296,
    progress: 1.5,
  });
  for (let i = 0; i < 300; i++) model.remove(String(i));
  assert.deepEqual(model.summary(), {
    total: 0,
    completed: 0,
    failed: 0,
    cancelled: 0,
    skipped: 0,
    pending: 0,
    progress: 0,
  });
});

test('a delayed clear keeps newer rows even after a later snapshot', async () => {
  const f = fixture();
  await tick();
  f.event({ taskId: 'old', state: 'completed', revision: 5 });
  f.event({ taskId: 'new', revision: 7 });
  f.view.apply({ revision: 8, concurrency: 2, paused: false, tasks: [] });
  f.view.apply({ revision: 6, concurrency: 1, paused: true, tasks: [] }, true);
  assert.deepEqual([...f.view.model.tasks.keys()], ['new']);
  assert.equal(f.nodes.get('batchList').children.length, 1);
  assert.equal(f.nodes.get('batchConcurrency').value, '2');
  assert.equal(f.view.model.summary().total, 1);
});

test('queued progress cannot re-enable a cancellation or duplicate the request', async () => {
  const f = fixture();
  await tick();
  const request = require('./fixtures').deferred();
  let count = 0;
  f.api.cancelAndDelete = () => {
    count++;
    return request.promise;
  };
  f.event({ taskId: 'one' });
  const button = f.nodes.get('batchList').children[0].children[5].children[0];
  const cancelling = button.onclick();
  f.event({ taskId: 'one', revision: 2, label: '正在合并音视频', state: 'merging' });
  assert.equal(button.disabled, true);
  await button.onclick();
  assert.equal(count, 1);
  f.event({ taskId: 'one', revision: 3, label: '正在取消并清理', state: 'merging' });
  request.resolve({ cancelled: true });
  await cancelling;
  assert.equal(button.disabled, true);
  f.event({ taskId: 'one', revision: 4, label: '已取消', state: 'cancelled' });
  assert.equal(button.hidden, true);
});

test('batch submission retains only invalid links and respects edits made during submission', async () => {
  const f = fixture();
  await tick();
  const input = f.nodes.get('batchInput');
  input.value = 'accepted\nbad-url';
  const result = {
    added: ['new'],
    duplicates: [],
    invalid: [{ line: 2, input: 'bad-url', error: '无效链接' }],
  };
  f.api.batchAdd = async () => result;
  await f.nodes.get('batchAdd').onclick();
  assert.equal(input.value, 'bad-url');
  assert.match(f.nodes.get('batchMessage').textContent, /第 2 行：无效链接/);
  const next = f.nodes.get('batchAdd').onclick();
  input.value = 'next-input';
  await next;
  assert.equal(input.value, 'next-input');
});
