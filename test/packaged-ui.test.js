const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const vm = require('node:vm');
const { pathToFileURL } = require('node:url');
const { prepare } = require('../scripts/prepare-tauri.cjs');
const { dom, deferred } = require('./fixtures');

function buildFixture(t) {
  const root = fs.realpathSync(os.tmpdir());
  const dir = fs.mkdtempSync(path.join(root, 'piku-down-ui-'));
  t.after(() => {
    assert.equal(path.dirname(fs.realpathSync(dir)), root);
    fs.rmSync(dir, { recursive: true });
  });
  prepare(dir);
  // 让 Node 使用和 WebView 相同的 ES 模块解析规则。
  fs.writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ type: 'module' }));
  return dir;
}

function loadClassicScripts(dir, file, window) {
  const html = fs.readFileSync(path.join(dir, file), 'utf8');
  const ctx = vm.createContext(window);
  for (const [, script] of html.matchAll(/<script src="([^"]+)"><\/script>/g)) {
    vm.runInContext(fs.readFileSync(path.join(dir, script), 'utf8'), ctx, { filename: script });
  }
}

test('desktop, core and packaged About view share the release version', (t) => {
  const { version } = require('../package.json');
  assert.equal(require('../src-tauri/tauri.conf.json').version, version);
  for (const folder of ['src-tauri', 'crates/piku-core']) {
    const manifest = fs.readFileSync(path.join(__dirname, '..', folder, 'Cargo.toml'), 'utf8');
    assert.equal(manifest.match(/^version\s*=\s*"([^"]+)"/m)?.[1], version, folder);
  }
  const html = fs.readFileSync(path.join(buildFixture(t), 'index.html'), 'utf8');
  assert.ok(html.includes('版本 ' + version + ' ·'));
});

test('packaged windows use the Tauri CSP, load the bridge first and contain every resource', (t) => {
  const dir = buildFixture(t);
  const { app } = require('../src-tauri/tauri.conf.json');
  assert.match(app.security.csp, /script-src 'self'/);
  assert.match(app.security.csp, /connect-src ipc:/);
  for (const file of ['index.html', 'login.html']) {
    const html = fs.readFileSync(path.join(dir, file), 'utf8');
    assert.doesNotMatch(html, /Content-Security-Policy/);
    const scripts = [...html.matchAll(/<script[^>]*src="([^"]+)"/g)].map((x) => x[1]);
    assert.equal(scripts[0], 'tauri-bridge.js');
    assert.equal(scripts.filter((s) => s === 'tauri-bridge.js').length, 1);
    for (const [, asset] of html.matchAll(/(?:src|href)="([^"]+)"/g)) {
      assert.ok(fs.existsSync(path.join(dir, asset)), asset);
    }
    const ids = [...html.matchAll(/\bid="([^"]+)"/g)].map((x) => x[1]);
    assert.equal(new Set(ids).size, ids.length);
  }
});

test('packaged UI boots and downloads through the real bridge using one settings request', async (t) => {
  const dir = buildFixture(t);
  const { window, document, $ } = dom();
  const calls = [];
  const events = new Map();
  const commands = {
    account: { logged: true, mid: 42, name: '测试账号' },
    batchState: { paused: true, concurrency: 1, tasks: [], revision: 0 },
    settings: { downloadDir: 'C:/saved', theme: 'dark', performance: false },
    windowState: { maximized: false, title: 'Piku Down · Test' },
    parse: { title: '样例', bvid: 'BV-test', pages: [{ page: 1, cid: 36, part: '样例' }] },
    formats: { video: [{ id: 80, label: '1080p', available: true }], audio: true },
    newTaskId: 'task-1',
    download: { file: 'C:/saved/test.mp4' },
    saveSettings: {},
    windowAction: {},
  };
  Object.assign(window, {
    window,
    document,
    setTimeout,
    clearTimeout,
    console,
    __PIKU_BOOT__: { arch: 'x64' },
    __TAURI__: {
      event: { listen: async (name, fn) => events.set(name, fn) },
      core: {
        invoke: async (name, { command, args }) => {
          assert.equal(name, 'dispatch');
          calls.push({ command, args });
          assert.ok(Object.hasOwn(commands, command), command);
          return commands[command];
        },
      },
    },
  });
  loadClassicScripts(dir, 'index.html', window);
  globalThis.window = window;
  globalThis.document = document;
  t.after(() => {
    delete globalThis.window;
    delete globalThis.document;
  });
  const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
  const [, entry] = html.match(/<script type="module" src="([^"]+)"/);
  await import(pathToFileURL(path.join(dir, entry)).href);
  await new Promise(setImmediate);
  assert.equal(document.documentElement.dataset.theme, 'dark');
  assert.equal($('folderName').textContent, 'C:/saved');
  assert.equal($('batchFolderName').textContent, 'C:/saved');
  assert.equal($('accountName').textContent, '测试账号');
  assert.equal($('windowQuote').textContent, 'Test');
  assert.deepEqual([...calls.map((item) => item.command)].sort(), [
    'account',
    'batchState',
    'settings',
    'windowState',
  ]);
  assert.ok(events.has('downloadState'));
  assert.ok(events.has('progress'));
  $('url').value = 'BV-test';
  $('downloadKind').value = 'video';
  await $('parse').onclick();
  await $('download').onclick();
  const [request] = calls.find((item) => item.command === 'download').args;
  assert.equal(request.folder, 'C:/saved');
  assert.equal(request.taskId, 'task-1');
  assert.equal(request.cid, 36);
  assert.equal(request.qn, 80);
  assert.equal($('progress').value, 100);
  $('backgroundBlur').value = '16';
  $('backgroundBlur').oninput();
  await $('windowClose').onclick();
  assert.deepEqual(
    calls.slice(-2).map((item) => item.command),
    ['saveSettings', 'windowAction'],
  );
});

test('stale QR polling errors do not replace a refreshed login code', async (t) => {
  const dir = buildFixture(t);
  const { window, document, $ } = dom('login.html');
  const first = deferred();
  let poll,
    current = 0;
  Object.assign(window, {
    window,
    document,
    setTimeout: (fn) => {
      poll = fn;
      return 1;
    },
    clearTimeout: () => {
      poll = undefined;
    },
    __TAURI__: {
      event: { listen: async () => {} },
      core: {
        invoke: async (_name, { command }) => {
          if (command === 'qr') return { key: ++current, image: 'code-' + current };
          if (command === 'poll') return first.promise;
          return null;
        },
      },
    },
  });
  loadClassicScripts(dir, 'login.html', window);
  await new Promise(setImmediate);
  assert.equal($('loginQr').src, 'code-1');
  const pending = poll();
  await $('refreshQr').onclick();
  assert.equal($('loginQr').src, 'code-2');
  first.reject(Error('stale'));
  await pending;
  assert.equal($('loginStatus').textContent, '等待扫码');
  await $('loginClose').onclick();
  assert.equal(poll, undefined);
});

test('a stale component check cannot re-enable install after an update succeeds', async (t) => {
  const dir = buildFixture(t);
  const { createExternalSettings } = await import(
    pathToFileURL(path.join(dir, 'external-ui.js')).href
  );
  const { document, $ } = dom();
  const stale = deferred();
  const update = deferred();
  let calls = 0;
  const api = {
    externalState: () => stale.promise,
    externalInstall: () => {
      calls++;
      return update.promise;
    },
  };
  const external = createExternalSettings(document, api, {}, 'x64');
  const loading = external.refresh();
  const button = $('externalInstall');
  const installing = button.onclick();
  await button.onclick();
  assert.equal(calls, 1);
  update.resolve({ version: '2', supported: true, installed: true });
  await installing;
  stale.resolve({
    accounts: { x: {}, youtube: {} },
    runtime: { version: '1', supported: true, installed: false },
  });
  await loading;
  assert.equal(button.disabled, true);
  assert.equal($('externalRuntimeState').textContent, '已就绪 · 2');
});
