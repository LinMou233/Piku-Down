const test = require('node:test');
const assert = require('node:assert/strict');
const { dom, deferred } = require('./fixtures');

test('settings writer combines slider input and keeps writes in order', async () => {
  const { createSettingsWriter } = await import('../ui/settings.mjs');
  const first = deferred(),
    calls = [];
  const writer = createSettingsWriter(
    {
      saveSettings: (entry) => {
        calls.push(entry);
        if (calls.length === 1) return first.promise;
      },
    },
    assert.fail,
  );
  writer.save({ blur: 1 });
  writer.save({ blur: 2 });
  writer.save({ theme: 'dark' }, true);
  writer.save({ theme: 'light', performance: true }, true);
  await Promise.resolve();
  assert.deepEqual(calls, [{ blur: 2, theme: 'dark' }]);
  first.resolve();
  await writer.flush();
  assert.deepEqual(calls, [
    { blur: 2, theme: 'dark' },
    { theme: 'light', performance: true },
  ]);
});

test('failed settings writes do not block later saves', async () => {
  const { createSettingsWriter } = await import('../ui/settings.mjs');
  const errors = [];
  const writes = [];
  const writer = createSettingsWriter(
    {
      saveSettings: async (changes) => {
        if (changes.blur === 1) throw new Error('write failed');
        writes.push(changes);
      },
    },
    (error) => errors.push(error.message),
  );
  await writer.save({ blur: 1 }, true);
  await writer.save({ blur: 2 }, true);
  assert.deepEqual(errors, ['write failed']);
  assert.deepEqual(writes, [{ blur: 2 }]);
});

test('a pending startup read cannot replace new preferences or a newly chosen folder', async () => {
  const { createSettings } = await import('../ui/settings.mjs');
  const { createFolders } = await import('../ui/elements.mjs');
  const { document, window, $ } = dom();
  const saved = deferred();
  const api = {
    settings: () => saved.promise,
    saveSettings: async () => {},
    initialTheme: 'light',
  };
  const folders = createFolders(document, api);
  const settings = createSettings({ document, window, api, folders });
  const loading = settings.init();
  $('themeToggle').onclick();
  folders.set('C:/new');
  saved.resolve({ theme: 'light', downloadDir: 'C:/old' });
  await loading;
  assert.equal(document.documentElement.dataset.theme, 'dark');
  assert.equal($('folderName').textContent, 'C:/new');
  assert.equal($('batchFolderName').textContent, 'C:/new');
  await settings.flush();
});

test('clearing history during an earlier read prevents removed rows from reappearing', async () => {
  const { createHistory } = await import('../ui/history.mjs');
  const { document, $ } = dom();
  const stale = deferred();
  const history = createHistory(document, {
    history: () => stale.promise,
    clearHistory: async () => [],
  });
  const reading = history.show(false);
  await $('clearHistory').onclick();
  stale.resolve([{ title: 'old', file: 'old.mp4', date: 0 }]);
  await reading;
  assert.equal($('historyCount').textContent, '0 条记录');
  assert.equal($('clearHistory').disabled, true);
  assert.equal($('historyList').children[0].textContent, '暂无下载记录');
});

test('history stays cached on back navigation and refreshes after a hidden download', async () => {
  const { createHistory } = await import('../ui/history.mjs');
  const { document, $ } = dom();
  let loads = 0;
  const history = createHistory(document, {
    history: async () => {
      loads++;
      return [];
    },
  });
  await history.show(false);
  await history.show(true);
  assert.equal(loads, 1);
  history.invalidate();
  assert.equal(loads, 1);
  await history.show(true);
  assert.equal(loads, 2);
});

test('switching favorite folders during a pending page leaves the latest cards and refresh action usable', async () => {
  const { createLibrary } = await import('../ui/library.mjs');
  const { document, $ } = dom();
  const pending = deferred();
  const api = {
    library: async ({ kind, folder }) => {
      if (kind === 'folders')
        return {
          folders: [
            { id: 11, title: 'one', count: 1 },
            { id: 22, title: 'two', count: 1 },
          ],
        };
      if (folder === 11) return pending.promise;
      return { items: [{ id: 'new', title: 'new', available: true }] };
    },
  };
  const library = createLibrary({
    document,
    api,
    navigation: { show() {} },
    downloads: { busy: () => false },
  });
  const loading = library.open('favorites');
  await new Promise(setImmediate);
  $('favoriteFolder').value = '22';
  await $('favoriteFolder').onchange();
  pending.resolve({ items: [{ id: 'old', title: 'old', available: true }] });
  await loading;
  assert.equal($('refreshLibrary').disabled, false);
  assert.equal($('libraryList').children.length, 1);
  assert.equal($('libraryList').children[0].children[1].children[0].textContent, 'new');
});

test('library entries deduplicate only identical watch records and use the returned cursor', async () => {
  const { createLibrary } = await import('../ui/library.mjs');
  const { document, $ } = dom();
  const cursor = { max: 10, view_at: 1700000000 };
  const calls = [];
  const api = {
    library: async (req) => {
      calls.push(req);
      const item = { id: 'av1', title: 'video', viewAt: 500, available: true };
      return req.page === 1
        ? { items: [item], cursor, hasMore: true }
        : { items: [item, { ...item, viewAt: 300 }] };
    },
  };
  const library = createLibrary({
    document,
    api,
    navigation: { show() {} },
    downloads: { busy: () => false },
  });
  await library.open('watched');
  await $('moreLibrary').onclick();
  assert.deepEqual(calls[1].cursor, cursor);
  assert.equal($('libraryList').children.length, 2);
  assert.equal($('moreLibrary').hidden, true);
});

test('logout discards a pending library read and the next login reloads the current tab', async () => {
  const { createLibrary } = await import('../ui/library.mjs');
  const { createAccount } = await import('../ui/account.mjs');
  const { document, window, $ } = dom();
  $('view-library').hidden = false;
  const pending = deferred(),
    kinds = [];
  let accountChanged;
  const api = {
    onAuthState: (fn) => {
      accountChanged = fn;
    },
    library: async ({ kind }) => {
      kinds.push(kind);
      if (kinds.length === 1) return pending.promise;
      return { items: [{ id: 'new', title: 'new', available: true }] };
    },
  };
  const library = createLibrary({
    document,
    api,
    navigation: { show() {} },
    downloads: { busy: () => false },
  });
  createAccount({ document, window, api, library, notify() {} });
  accountChanged({ logged: true, mid: 42 });
  const loading = library.open('watched');
  accountChanged({ logged: false });
  pending.resolve({ items: [{ id: 'old', title: 'old', available: true }] });
  await loading;
  assert.equal($('libraryList').children.length, 0);
  assert.equal($('libraryLogin').hidden, false);
  assert.match($('libraryStatus').textContent, /登录/);
  accountChanged({ logged: true, mid: 53 });
  await new Promise(setImmediate);
  assert.deepEqual(kinds, ['watched', 'watched']);
  assert.equal($('libraryLogin').hidden, true);
  assert.equal($('libraryList').children[0].children[1].children[0].textContent, 'new');
});

test('remember toggles persistence without losing the parsed selection', async () => {
  const { createExternalSettings } = await import('../ui/external-ui.js');
  const { document, $ } = dom();
  const invalidated = [];
  const accounts = (saved, persistent) => ({
    x: { saved, persistent },
    youtube: { saved: false, persistent: false },
  });
  const api = {
    externalState: async () => ({ accounts: accounts(true, false), runtime: { installed: true } }),
    externalRemember: async (platform, remember) => {
      assert.equal(platform, 'x');
      return accounts(true, remember);
    },
    externalClear: async () => accounts(false, false),
    externalImport: async () => accounts(true, false),
  };
  const downloads = { invalidateAccess: (platform) => invalidated.push(platform) };
  const settings = createExternalSettings(document, api, downloads, 'x64');
  await settings.refresh();
  $('xRemember').checked = true;
  await $('xRemember').onchange();
  assert.equal($('xRemember').checked, true);
  assert.deepEqual(invalidated, []);
  await $('xClear').onclick();
  assert.equal($('xRemember').checked, false);
  assert.deepEqual(invalidated, ['x']);
  await $('xImport').onclick();
  assert.deepEqual(invalidated, ['x', 'x']);
});
