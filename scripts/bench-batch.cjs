// 在 300 个任务里轮流更新 3 个下载中的任务，每条事件都读取统计。
const assert = require('node:assert/strict');
const path = require('node:path');
const { performance } = require('node:perf_hooks');

const events = Array.from({ length: 10_000 }, (_, i) => ({
  taskId: String(i % 3),
  state: 'downloading',
  progress: (i % 1000) / 10,
  source: 'batch',
  revision: i + 2,
}));

function measure({ createBatchModel }) {
  const model = createBatchModel();
  for (let i = 0; i < 300; i++) {
    model.update({
      taskId: String(i),
      state: i >= 200 ? 'completed' : 'queued',
      progress: 0,
      source: 'batch',
      revision: 1,
    });
  }
  const start = performance.now();
  let sum = 0;
  for (const task of events) {
    model.update(task);
    sum += model.summary().progress;
  }
  const ms = performance.now() - start;
  assert.equal(model.summary().total, 300);
  assert.ok(Number.isFinite(sum));
  return { ms, sum };
}

const current = require('../ui/batch.js');
const original = process.argv[2] && require(path.resolve(process.argv[2], 'ui/batch.js'));
const samples = [];
const previous = [];
measure(current);
if (original) measure(original);
for (let i = 0; i < 11; i++) {
  const before = original && measure(original);
  const after = measure(current);
  samples.push(after.ms);
  if (before) {
    assert.ok(Math.abs(before.sum - after.sum) < 0.0001, '进度统计不一致');
    previous.push(before.ms);
  }
}
const median = (ms) => ms.sort((a, b) => a - b)[Math.floor(ms.length / 2)].toFixed(3);
if (original) console.log('original (ms)', median(previous));
console.log('current (ms)', median(samples));
