const test = require('node:test');
const assert = require('node:assert/strict');
const { dom } = require('./fixtures');

test('return from parsing restores library contents and scroll without reloading', async () => {
  const { createNavigation } = await import('../ui/navigation.mjs');
  const { document, window, $ } = dom();
  let historyLoads = 0;
  const nav = createNavigation(document, window, (view, back) => {
    if (view === 'history' && !back) historyLoads++;
  });
  const back = $('backView');
  nav.show('library');
  window.scrollY = 630;
  nav.show('parse');
  assert.equal(window.scrollY, 0);
  back.onclick();
  assert.equal($('view-library').hidden, false);
  assert.equal(window.scrollY, 630);
  assert.equal(historyLoads, 0);
  back.onclick();
  assert.equal($('view-parse').hidden, false);
  assert.equal(back.disabled, true);
  nav.show('history');
  nav.show('parse');
  back.onclick();
  assert.equal(historyLoads, 1);
  assert.equal($('view-history').hidden, false);
});
