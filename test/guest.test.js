const test = require('node:test');
const assert = require('node:assert/strict');
const { createGuestNotice } = require('../ui/guest-notice');
test('guest startup notice appears once for exactly five seconds', () => {
  const element = { hidden: true };
  let callback,
    delay,
    schedules = 0;
  const observe = createGuestNotice(
    element,
    (fn, ms) => {
      callback = fn;
      delay = ms;
      schedules++;
      return 1;
    },
    () => {},
  );
  observe({ logged: false });
  assert.equal(element.hidden, false);
  assert.equal(delay, 5000);
  observe({ logged: false });
  assert.equal(schedules, 1);
  callback();
  assert.equal(element.hidden, true);
  observe({ logged: false });
  assert.equal(element.hidden, true);
});
test('signed in startup has no guest notice, and signing in hides an existing notice', () => {
  const element = { hidden: true };
  let schedules = 0,
    cancelled = false;
  const observe = createGuestNotice(
    element,
    () => ++schedules,
    () => {
      cancelled = true;
    },
  );
  observe({ logged: true });
  assert.equal(schedules, 0);
  const guest = createGuestNotice(
    element,
    () => ++schedules,
    () => {
      cancelled = true;
    },
  );
  guest({ logged: false });
  guest({ logged: true });
  assert.equal(element.hidden, true);
  assert.equal(cancelled, true);
});
