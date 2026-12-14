import { coverUrl } from './elements.mjs';

export function createAccount({ document, window, api, library, notify }) {
  const $ = (id) => document.getElementById(id);
  const card = $('accountCard');
  const avatar = $('avatar');
  const image = $('avatarImage');
  const reduced = window.matchMedia('(prefers-reduced-motion: reduce)');
  let animation;
  let profile;
  let revision = 0;

  function showFallback() {
    image.hidden = true;
    image.removeAttribute('src');
    $('avatarFallback').hidden = false;
  }

  function apply(next) {
    revision++;
    if (profile && next.mid !== profile.mid) library.reset(next.logged);
    profile = next;
    const { logged, name, vip, face, mid, level, vipDue } = next;
    $('login').textContent = $('biliSettingsLogin').textContent = logged ? '退出登录' : '扫码登录';
    $('biliAccountState').textContent = logged ? '已登录 · ' + name : '未登录';
    $('accountName').textContent = logged ? name : '未登录';
    $('accountName').classList.toggle('vip', !!vip);
    $('accountType').textContent = !logged ? '登录后查看账户信息' : vip ? next.vipLabel : '普通会员';
    $('accountDetails').hidden = !logged;
    $('accountUid').textContent = 'UID · ' + (mid || '');
    $('accountLevel').textContent = '等级 · Lv.' + (level ?? 0);
    $('accountExpiry').textContent =
      vip && vipDue ? '会员有效期 · ' + new Date(vipDue).toLocaleDateString('zh-CN') : '';
    $('accountMessage').textContent = next.error ? '暂时无法更新账号信息' : '';
    const src = logged && coverUrl(face, true);
    if (src) {
      if (image.src !== src) image.src = src;
      image.hidden = false;
      $('avatarFallback').hidden = true;
    } else showFallback();
    notify(next);
  }

  async function init() {
    const before = revision;
    try {
      const result = await api.account();
      if (revision === before) apply(result);
    } catch (error) {
      if (revision === before) $('accountMessage').textContent = error.message;
    }
  }

  async function toggleLogin(message) {
    $('login').disabled = $('biliSettingsLogin').disabled = true;
    message.textContent = '';
    const before = revision;
    try {
      if (profile?.logged) {
        await api.logout();
        if (revision === before) apply({ logged: false });
      } else {
        const result = await api.openLogin();
        if (result && revision === before) apply(result);
      }
    } catch (error) {
      message.textContent = error.message;
    } finally {
      $('login').disabled = $('biliSettingsLogin').disabled = false;
    }
  }

  function setOpen(open) {
    const wasOpen = avatar.getAttribute('aria-expanded') === 'true';
    if (open === wasOpen) return;
    avatar.setAttribute('aria-expanded', String(open));
    avatar.setAttribute('aria-label', open ? '收起账户详情' : '展开账户详情');
    const disabled = document.documentElement.dataset.performance === 'true' || reduced.matches;
    const style = animation && !disabled ? window.getComputedStyle(card) : null;
    const start = style && { opacity: style.opacity, transform: style.transform };
    animation?.cancel();
    animation = null;
    card.hidden = disabled && !open;
    if (open) $('closeAccount').focus({ preventScroll: true });
    if (disabled) return;
    const frames = open
      ? [
          start || { opacity: 0, transform: 'translate(-18px,-8px) scale(.78)' },
          { opacity: 1, transform: 'translate(2px,0) scale(1.04)', offset: 0.7 },
          { opacity: 1, transform: 'translate(0,0) scale(1)' },
        ]
      : [
          start || { opacity: 1, transform: 'scale(1)' },
          { opacity: 0.95, transform: 'translate(2px,0) scale(1.02)', offset: 0.22 },
          { opacity: 0, transform: 'translate(-14px,-6px) scale(.82)' },
        ];
    const current = card.animate(frames, {
      duration: open ? 480 : 280,
      easing: 'cubic-bezier(.22,.8,.24,1)',
      fill: 'both',
    });
    animation = current;
    current.onfinish = () => {
      if (animation !== current) return;
      card.hidden = !open;
      current.cancel();
      animation = null;
    };
  }

  function dismiss() {
    setOpen(false);
    avatar.focus({ preventScroll: true });
  }
  avatar.onclick = () => setOpen(avatar.getAttribute('aria-expanded') !== 'true');
  $('closeAccount').onclick = dismiss;
  document.addEventListener('pointerdown', (event) => {
    if (!card.hidden && !card.contains(event.target) && !avatar.contains(event.target)) setOpen(false);
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && !card.hidden) dismiss();
  });
  image.onerror = showFallback;
  $('login').onclick = () => toggleLogin($('accountMessage'));
  $('biliSettingsLogin').onclick = () => toggleLogin($('externalStatus'));
  api.onAuthState(apply);
  return { init, close: () => setOpen(false) };
}
