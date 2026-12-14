import { coverUrl, element, option } from './elements.mjs';

const sections = { favorites: '收藏夹', later: '稍后再看', watched: '历史记录' };
const date = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium', timeStyle: 'short' });

function durationLabel(seconds) {
  const n = Math.max(0, Math.floor(seconds));
  return Math.floor(n / 60) + ':' + String(n % 60).padStart(2, '0');
}

function makeCard(document, item, selectVideo) {
  const card = element(document, 'article', 'video-card glass');
  const picture = element(document, 'div', 'video-thumbnail');
  picture.append(element(document, 'span', '', 'B.'));
  const src = coverUrl(item.cover, true);
  if (src) {
    const image = element(document, 'img');
    image.alt = '';
    image.loading = 'lazy';
    image.decoding = 'async';
    image.referrerPolicy = 'no-referrer';
    image.onerror = () => image.remove();
    image.src = src;
    picture.append(image);
  }
  if (item.duration)
    picture.append(element(document, 'span', 'video-duration', durationLabel(item.duration)));
  const info = element(document, 'div', 'video-info');
  const time = item.viewAt ? date.format(item.viewAt * 1000) : '';
  const details = [item.owner, time].filter(Boolean).join(' · ');
  const button = element(document, 'button', '', item.available && item.id ? '解析视频' : '暂不可用');
  button.disabled = !item.available || !item.id;
  button.onclick = () => selectVideo(item.id);
  info.append(element(document, 'b', '', item.title), element(document, 'p', 'hint', details), button);
  card.append(picture, info);
  return card;
}

export function createLibrary({ document, api, navigation, downloads }) {
  const $ = (id) => document.getElementById(id);
  const list = $('libraryList');
  const folders = $('favoriteFolder');
  const more = $('moreLibrary');
  const refresh = $('refreshLibrary');
  const login = $('libraryLogin');
  const status = $('libraryStatus');
  const tabs = document.querySelectorAll('.library-tabs button');
  let current;
  let selected = 'favorites';

  function reset(logged) {
    current = undefined;
    status.textContent = logged ? '' : '登录后查看B站内容';
    list.replaceChildren();
    folders.replaceChildren();
    login.hidden = logged;
    folders.hidden = more.hidden = true;
    refresh.disabled = false;
    if (logged && !$('view-library').hidden) return open(selected);
  }

  function selectVideo(id) {
    if (downloads.busy()) {
      status.textContent = '当前视频正在下载';
      return;
    }
    navigation.show('parse');
    $('url').value = id;
    return downloads.parse();
  }

  function fail(error) {
    status.textContent = error.message;
    login.hidden = !/登录|-101/.test(error.message);
  }

  function render(page, result) {
    const cards = [];
    for (const item of result.items) {
      const key = item.id + ':' + (item.viewAt || 0);
      if (page.seen.has(key)) continue;
      page.seen.add(key);
      cards.push(makeCard(document, item, selectVideo));
    }
    list.append(...cards);
    page.number = result.page || page.number + 1;
    page.cursor = result.cursor;
    more.hidden = !result.hasMore;
    status.textContent = page.seen.size ? `已显示 ${page.seen.size} 个视频` : '暂无视频';
  }

  async function load(page, loadFolders = false) {
    page.loading = more.disabled = refresh.disabled = true;
    login.hidden = true;
    status.textContent = '正在加载…';
    try {
      if (loadFolders) {
        const result = await api.library({ kind: 'folders' });
        if (page !== current) return;
        if (!result.folders.length) {
          status.textContent = '暂无收藏夹';
          return;
        }
        folders.replaceChildren(
          ...result.folders.map((f) => option(document, `${f.title}（${f.count}）`, f.id)),
        );
        const previous = result.folders.find((f) => String(f.id) === String(page.folder));
        page.folder = (previous || result.folders[0]).id;
        folders.value = page.folder;
        folders.hidden = false;
      }
      const result = await api.library({
        kind: selected,
        folder: page.folder,
        page: page.number + 1,
        cursor: page.cursor,
      });
      if (page === current) render(page, result);
    } catch (error) {
      if (page === current) fail(error);
    } finally {
      if (page === current) page.loading = more.disabled = refresh.disabled = false;
    }
  }

  function open(kind, folder = null) {
    const previous = selected === kind ? current?.folder : null;
    selected = kind;
    current = { folder: folder ?? previous ?? null, number: 0, cursor: null, seen: new Set() };
    navigation.show('library');
    $('libraryTitle').textContent = sections[kind];
    for (const tab of tabs) {
      const active = tab.dataset.library === kind;
      tab.classList.toggle('active', active);
      tab.setAttribute('aria-pressed', String(active));
    }
    list.replaceChildren();
    more.hidden = true;
    folders.hidden = folder === null;
    return load(current, kind === 'favorites' && folder === null);
  }

  for (const button of document.querySelectorAll('[data-library]'))
    button.onclick = () => open(button.dataset.library);
  refresh.onclick = () => open(selected);
  folders.onchange = () => open('favorites', Number(folders.value));
  more.onclick = () => {
    if (current && !current.loading && !more.hidden) return load(current);
  };
  login.onclick = async () => {
    try {
      await api.openLogin();
    } catch (error) {
      fail(error);
    }
  };
  function restore() {
    if (!current && login.hidden) return open(selected);
  }
  return { reset, open, restore };
}
