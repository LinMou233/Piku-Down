const test = require('node:test'),
  assert = require('node:assert/strict');
const { dom, deferred } = require('./fixtures');
let createFolders, createDownloadView;
test.before(async () => {
  ({ createFolders } = await import('../ui/elements.mjs'));
  ({ createDownloadView } = await import('../ui/download.mjs'));
});
const sample = (title = 'sample') => ({ title, bvid: title, pages: [{ cid: 1, page: 1, part: title }] });
const available = { video: [{ id: 80, label: '1080p', available: true }], audio: true };
function renderer(overrides = {}) {
  const { document, $ } = dom();
  $('progress').value = 0;
  $('downloadKind').value = 'video';
  $('audioOutput').value = 'm4a';
  $('accessMode').value = 'public';
  const calls = [],
    revealed = [],
    saved = [];
  let progress;
  const bili = {
    parse: async () => sample(),
    formats: async () => available,
    settings: async () => ({ downloadDir: 'C:/test' }),
    download: async (opts) => {
      calls.push(opts);
      return { file: 'C:/test/' + opts.title + '.mp4' };
    },
    reveal: (file) => revealed.push(file),
    onProgress: (fn) => {
      progress = fn;
    },
    cancel: async () => ({ cancelled: true }),
    ...overrides,
  };
  const folders = createFolders(document, bili);
  if (!overrides.settings) folders.set('C:/test');
  const controller = createDownloadView({
    document,
    api: bili,
    folders,
    onSaved: () => saved.push(true),
  });
  const parse = () => $('parse').onclick();
  const download = () => $('download').onclick();
  return {
    $,
    bili,
    calls,
    revealed,
    folders,
    controller,
    saved,
    progress,
    parse,
    download,
    seed: async () => {
      await parse();
      await download();
      assert.equal($('progress').value, 100);
    },
  };
}
function cleared(r) {
  assert.equal(r.$('progress').value, 0);
  assert.equal(r.$('progressText').textContent, '');
  assert.equal(r.$('reveal').hidden, true);
  assert.equal(r.$('reveal').disabled, true);
}

test('changing the single download directory also updates the batch directory hint', async () => {
  const r = renderer();
  r.bili.folder = async () => 'C:/new-folder';
  await r.$('folder').onclick();
  assert.equal(r.$('folderName').textContent, 'C:/new-folder');
  assert.equal(r.$('batchFolderName').textContent, 'C:/new-folder');
  assert.equal(r.folders.get(), 'C:/new-folder');
});

test('reparse clears completed output immediately, including while parse is pending', async () => {
  const r = renderer();
  await r.seed();
  const next = deferred();
  r.bili.parse = () => next.promise;
  const pending = r.parse();
  cleared(r);
  assert.equal(r.$('download').disabled, true);
  assert.equal(r.$('cancel').hidden, true);
  r.$('reveal').onclick();
  assert.equal(r.revealed.length, 0);
  next.resolve(sample('next'));
  await pending;
  cleared(r);
});
test('failed reparse leaves no previous completion or reveal action', async () => {
  const r = renderer();
  await r.seed();
  r.bili.parse = async () => {
    throw Error('parse failed');
  };
  await r.parse();
  cleared(r);
  assert.equal(r.$('status').textContent, 'parse failed');
});
test('new download starts at zero and keeps the completed file reveal action', async () => {
  const r = renderer();
  await r.seed();
  const next = deferred();
  r.bili.download = () => next.promise;
  const pending = r.download();
  cleared(r);
  assert.equal(r.$('cancel').hidden, false);
  assert.equal(r.$('download').disabled, true);
  r.progress({ label: 'downloading', received: 25, total: 100 });
  assert.equal(r.$('progress').value, 25);
  next.resolve({ file: 'C:/test/new.mp4', video: { width: 1920, height: 1080, fps: 30 } });
  await pending;
  assert.equal(r.$('progress').value, 100);
  assert.equal(r.$('progressText').textContent, '已保存：C:/test/new.mp4');
  assert.equal(r.$('reveal').hidden, false);
  r.$('reveal').onclick();
  assert.deepEqual(r.revealed, ['C:/test/new.mp4']);
});
test('a completed download with a cleanup warning keeps the saved file and shows the warning', async () => {
  const r = renderer({
    download: async () => ({
      file: 'C:/test/warn.mp4',
      warning: '正式文件已保存，但暂存文件清理失败：busy',
    }),
  });
  await r.parse();
  await r.download();
  assert.equal(r.$('progress').value, 100);
  assert.equal(r.$('progressText').textContent, '已保存：C:/test/warn.mp4');
  assert.equal(r.$('reveal').hidden, false);
  assert.match(r.$('status').textContent, /^下载完成 · 正式文件已保存.*busy$/);
});
test('unknown total (fragmented downloads) still shows downloaded amount, then switches to a ratio', async () => {
  const r = renderer();
  await r.parse();
  const next = deferred();
  r.bili.download = () => next.promise;
  let cleared = false;
  r.$('progress').removeAttribute = (name) => {
    if (name === 'value') cleared = true;
  };
  const pending = r.download();
  r.progress({ label: '正在下载', received: 52428800, total: 0 });
  assert.equal(r.$('progressText').textContent, '正在下载 · 已下载50.0 MB');
  assert.equal(cleared, true);
  r.progress({ label: '正在下载', received: 52428800, total: 104857600 });
  assert.equal(r.$('progress').value, 50);
  assert.equal(r.$('progressText').textContent, '正在下载 · 50.0 / 100.0 MB');
  next.resolve({
    file: 'C:/test/hdr.mp4',
    video: { width: 3840, height: 2160, fps: 60, codec: 'hevc' },
  });
  await pending;
  assert.match(r.$('status').textContent, /3840×2160 · 60 fps · HEVC$/);
  assert.equal(r.$('progress').value, 100);
});
test('progress after completion or during a new parse cannot overwrite UI state', async () => {
  const r = renderer();
  await r.seed();
  const saved = r.$('progressText').textContent;
  r.progress({ label: 'late', received: 1, total: 2 });
  assert.equal(r.$('progressText').textContent, saved);
  assert.equal(r.$('progress').value, 100);
  const next = deferred();
  r.bili.parse = () => next.promise;
  const pending = r.parse();
  r.progress({ label: 'late', received: 1, total: 2 });
  cleared(r);
  assert.equal(r.$('status').textContent, '正在解析视频…');
  next.resolve(sample());
  await pending;
});
test('old formats success cannot populate a new parse while its request is pending', async () => {
  const old = deferred(),
    started = deferred(),
    r = renderer({
      formats: () => {
        started.resolve();
        return old.promise;
      },
    });
  const first = r.parse();
  await started.promise;
  const next = deferred();
  r.bili.parse = () => next.promise;
  r.bili.formats = async () => available;
  const second = r.parse();
  old.resolve(available);
  await first;
  assert.equal(r.$('quality').options.length, 0);
  assert.equal(r.$('download').disabled, true);
  assert.equal(r.$('parse').disabled, true);
  next.resolve(sample('new'));
  await second;
  assert.equal(r.$('title').textContent, 'new');
  assert.equal(r.$('quality').options.length, 1);
});
test('stale parse success and failure cannot replace the latest result or status', async () => {
  for (const fail of [false, true]) {
    const old = deferred(),
      r = renderer({ parse: () => old.promise });
    const first = r.parse();
    r.bili.parse = async () => sample('new');
    await r.parse();
    const status = r.$('status').textContent;
    if (fail) old.reject(Error('old parse failed'));
    else old.resolve(sample('old'));
    await first;
    assert.equal(r.$('title').textContent, 'new');
    assert.equal(r.$('status').textContent, status);
    assert.equal(r.$('parse').disabled, false);
  }
});
test('stale formats errors do not replace a newer parse status', async () => {
  const old = deferred(),
    started = deferred(),
    r = renderer({
      formats: () => {
        started.resolve();
        return old.promise;
      },
    });
  const first = r.parse();
  await started.promise;
  r.bili.formats = async () => available;
  r.bili.parse = async () => sample('new');
  await r.parse();
  const status = r.$('status').textContent;
  old.reject(Error('old formats failed'));
  await first;
  assert.equal(r.$('status').textContent, status);
});
test('returning home invalidates pending formats and clears completed state', async () => {
  const r = renderer();
  await r.seed();
  const old = deferred(),
    started = deferred();
  r.bili.formats = () => {
    started.resolve();
    return old.promise;
  };
  const pending = r.parse();
  await started.promise;
  r.$('parseHome').onclick();
  old.resolve(available);
  await pending;
  cleared(r);
  assert.equal(r.$('result').hidden, true);
  assert.equal(r.$('download').disabled, true);
  assert.equal(r.$('status').textContent, '准备就绪');
});
test('settings lookup is locked immediately and late progress is ignored until download starts', async () => {
  const settings = deferred(),
    transfer = deferred(),
    r = renderer({ settings: () => settings.promise });
  await r.parse();
  let requests = 0;
  r.bili.download = () => {
    requests++;
    return transfer.promise;
  };
  const first = r.download(),
    second = r.download();
  cleared(r);
  assert.equal(r.$('parse').disabled, true);
  r.progress({ label: 'late', received: 100, total: 100 });
  cleared(r);
  settings.resolve({ downloadDir: 'C:/test' });
  await Promise.resolve();
  transfer.resolve({ file: 'C:/test/new.mp4' });
  await Promise.all([first, second]);
  assert.equal(r.$('progress').value, 100);
  assert.equal(requests, 1);
});
test('failed download clears old completion and ignores late progress', async () => {
  const r = renderer();
  await r.seed();
  r.bili.download = async () => {
    throw Error('download failed');
  };
  await r.download();
  cleared(r);
  r.progress({ label: 'late', received: 100, total: 100 });
  cleared(r);
  assert.equal(r.$('status').textContent, 'download failed');
  assert.equal(r.$('parse').disabled, false);
});
test('late cancel response or error cannot change a new download or its buttons', async () => {
  for (const fail of [false, true]) {
    const old = deferred(),
      cancel = deferred(),
      next = deferred(),
      r = renderer({ download: () => old.promise, cancel: () => cancel.promise });
    await r.parse();
    const first = r.download(),
      cancelling = r.$('cancel').onclick();
    old.reject(Error('cancelled'));
    await first;
    r.bili.download = () => next.promise;
    const second = r.download();
    const status = r.$('status').textContent;
    if (fail) cancel.reject(Error('old cleanup failed'));
    else cancel.resolve({ cancelled: true });
    await cancelling;
    assert.equal(r.$('status').textContent, status);
    assert.equal(r.$('progressText').textContent, '');
    assert.equal(r.$('parse').disabled, true);
    assert.equal(r.$('cancel').hidden, false);
    next.resolve({ file: 'C:/test/new.mp4' });
    await second;
  }
});
test('cancelled download keeps cleanup message and ignores subsequent progress', async () => {
  const transfer = deferred(),
    cancel = deferred(),
    r = renderer({ download: () => transfer.promise, cancel: () => cancel.promise });
  await r.parse();
  const downloading = r.download(),
    cancelling = r.$('cancel').onclick();
  transfer.reject(Error('下载已取消'));
  await downloading;
  cancel.resolve({ cancelled: true });
  await cancelling;
  assert.equal(r.$('progress').value, 0);
  assert.equal(r.$('reveal').hidden, true);
  const text = r.$('progressText').textContent;
  r.progress({ label: 'late', received: 99, total: 100 });
  assert.equal(r.$('progressText').textContent, text);
  assert.match(text, /已清理/);
});
test('component installation progress still updates settings without changing download progress', () => {
  const r = renderer();
  r.$('view-settings').hidden = false;
  r.progress({ label: 'installing', received: 5, total: 10 });
  assert.equal(r.$('externalStatus').textContent, 'installing');
  assert.equal(r.$('progress').value, 0);
  assert.equal(r.$('progressText').textContent, '');
});
test('a no-task cancel reply cannot replace a successful completion', async () => {
  const transfer = deferred(),
    cancel = deferred(),
    r = renderer({ download: () => transfer.promise, cancel: () => cancel.promise });
  await r.parse();
  const downloading = r.download(),
    cancelling = r.$('cancel').onclick();
  transfer.resolve({ file: 'C:/test/done.mp4' });
  await downloading;
  cancel.resolve({ cancelled: false });
  await cancelling;
  assert.equal(r.$('progressText').textContent, '已保存：C:/test/done.mp4');
  assert.equal(r.$('reveal').hidden, false);
});
test('batch task progress never changes the original single-download UI', async () => {
  const transfer = deferred(),
    r = renderer({ download: () => transfer.promise });
  await r.parse();
  const pending = r.download();
  r.progress({ taskId: 'batch-id', source: 'batch', label: 'other task', received: 90, total: 100 });
  assert.equal(r.$('progress').value, 0);
  assert.equal(r.$('progressText').textContent, '');
  transfer.resolve({ file: 'single.mp4' });
  await pending;
});
test('single task IDs reject a previous task progress event and scope cancellation', async () => {
  const started = deferred(),
    transfer = deferred();
  let cancelled;
  const r = renderer({
    newTaskId: async () => 'current-id',
    download: () => {
      started.resolve();
      return transfer.promise;
    },
    cancel: (id) => {
      cancelled = id;
    },
  });
  await r.parse();
  const pending = r.download();
  await started.promise;
  r.progress({ taskId: 'previous-id', source: 'single', label: 'old', received: 100, total: 100 });
  assert.equal(r.$('progress').value, 0);
  r.progress({ taskId: 'current-id', source: 'single', label: 'current', received: 25, total: 100 });
  assert.equal(r.$('progress').value, 25);
  r.$('cancel').onclick();
  assert.equal(cancelled, 'current-id');
  transfer.resolve({ file: 'single.mp4' });
  await pending;
});
test('component installation status remains visible after a tagged single download has completed', async () => {
  const r = renderer({ newTaskId: async () => 'completed-id' });
  await r.seed();
  r.$('view-settings').hidden = false;
  r.progress({ label: 'installing', received: 5, total: 10 });
  assert.equal(r.$('externalStatus').textContent, 'installing');
  assert.equal(r.$('progress').value, 100);
  assert.match(r.$('progressText').textContent, /已保存/);
});

const multiPage = () => ({
  ...sample(),
  pages: [
    { cid: 101, page: 1, part: 'one' },
    { cid: 102, page: 2, part: 'two' },
  ],
});

test('changing pages clears completion and rejects previous audio availability until formats finish', async () => {
  const r = renderer({ parse: async () => multiPage() });
  await r.seed();
  const previousCalls = r.calls.length;
  r.$('downloadKind').value = 'audio';
  r.$('downloadKind').onchange();
  const next = deferred();
  r.bili.formats = () => next.promise;
  r.$('page').value = '1';
  const pending = r.$('page').onchange();
  cleared(r);
  assert.equal(r.$('downloadKind').disabled, true);
  r.$('downloadKind').onchange();
  await r.download();
  assert.equal(r.calls.length, previousCalls);
  next.resolve({ ...available, audio: false });
  await pending;
  assert.equal(r.$('downloadKind').value, 'video');
  assert.equal(r.$('download').disabled, false);
  await r.download();
  assert.equal(r.calls.at(-1).cid, 102);
  assert.equal(r.calls.at(-1).qn, 80);
  assert.equal(r.calls.at(-1).kind, 'video');
});

test('stale page format responses never overwrite a newer selection', async () => {
  const r = renderer({ parse: async () => multiPage() });
  await r.parse();
  const stale = deferred();
  r.bili.formats = (_id, cid) => (cid === 102 ? stale.promise : Promise.resolve(available));
  r.$('page').value = '1';
  const pending = r.$('page').onchange();
  r.$('page').value = '0';
  await r.$('page').onchange();
  stale.resolve({ video: [], audio: true });
  await pending;
  assert.equal(r.$('quality').value, '80');
  assert.equal(r.$('downloadKind').value, 'video');
  assert.match(r.$('filename').value, /P1 one$/);
});

test('audio-only entries select a working output and external format IDs remain strings', async () => {
  const r = renderer({
    parse: async () => ({ ...sample(), platform: 'youtube' }),
    formats: async () => ({ video: [], audio: true }),
  });
  await r.parse();
  assert.equal(r.$('downloadKind').value, 'audio');
  assert.equal(r.$('download').disabled, false);
  r.$('audioOutput').value = 'mp3';
  await r.download();
  assert.equal(r.calls[0].audioFormat, 'mp3');
  assert.equal(r.calls[0].kind, 'audio');
  r.bili.formats = async () => ({
    video: [{ id: 'hd-1', label: '1080p', available: true }],
    audio: false,
  });
  await r.parse();
  await r.download();
  assert.equal(r.calls[1].qn, 'hd-1');
  assert.equal(r.calls[1].kind, 'video');
  assert.equal(r.$('downloadKind').querySelector('[value=video]').textContent, '仅视频');
});

test('cancel response arriving before download rejection retains cleanup and ignores new progress', async () => {
  const transfer = deferred();
  const r = renderer({ download: () => transfer.promise });
  await r.parse();
  const running = r.download();
  await r.$('cancel').onclick();
  assert.equal(r.$('cancel').disabled, true);
  r.progress({ label: 'late', received: 90, total: 100 });
  transfer.reject(new Error('下载已取消'));
  await running;
  assert.equal(r.$('status').textContent, '下载已取消');
  assert.match(r.$('progressText').textContent, /已清理/);
});

test('the input invalidates pending parses and IME confirmation does not submit', async () => {
  const request = deferred();
  let calls = 0;
  const r = renderer({
    parse: () => {
      calls++;
      return request.promise;
    },
  });
  r.$('url').onkeydown({ key: 'Enter', isComposing: true });
  assert.equal(calls, 0);
  const pending = r.$('url').onkeydown({ key: 'Enter', isComposing: false });
  r.$('url').value = 'different-link';
  r.$('url').oninput();
  request.resolve(sample('stale'));
  await pending;
  assert.equal(r.$('url').value, 'different-link');
  assert.equal(r.$('result').hidden, true);
  assert.equal(r.$('parse').disabled, false);
});

test('changing session cookies invalidates only the matching platform and keeps the link', async () => {
  const r = renderer({ parse: async () => ({ ...sample(), platform: 'x' }) });
  r.$('url').value = 'https://x.com/a/status/123';
  await r.parse();
  r.controller.invalidateAccess('x');
  assert.equal(r.$('result').hidden, false);
  r.$('accessMode').value = 'session';
  r.$('accessMode').onchange();
  await r.parse();
  r.controller.invalidateAccess('youtube');
  assert.equal(r.$('result').hidden, false);
  r.controller.invalidateAccess('x');
  assert.equal(r.$('result').hidden, true);
  assert.equal(r.$('url').value, 'https://x.com/a/status/123');
});

test('revealing a file reports failures without changing completion state', async () => {
  const r = renderer({
    reveal: async () => {
      throw Error('文件不存在');
    },
  });
  await r.seed();
  await r.$('reveal').onclick();
  assert.equal(r.$('status').textContent, '文件不存在');
  assert.equal(r.$('progress').value, 100);
});
