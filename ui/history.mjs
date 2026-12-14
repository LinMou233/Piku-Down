import { element, platformName } from './elements.mjs';

const date = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium', timeStyle: 'medium' });

export function createHistory(document, api) {
  const $ = (id) => document.getElementById(id);
  const list = $('historyList');
  const message = $('historyStatus');
  const clear = $('clearHistory');
  let revision = 0;
  let dirty = true;

  function row(item) {
    const node = element(document, 'article', 'history-item glass');
    const info = element(document, 'div');
    const source = item.platform ? platformName(item.platform) : item.bvid || 'B站';
    const timestamp = new Date(item.date);
    const metadata = [
      item.kind === 'audio' ? '音频' : '',
      source,
      Number.isFinite(timestamp.getTime()) ? date.format(timestamp) : '',
    ].filter(Boolean);
    info.append(
      element(document, 'b', '', item.title),
      element(document, 'p', 'hint', metadata.join(' · ')),
      element(document, 'p', 'history-path', item.file),
    );
    const button = element(document, 'button', '', '打开位置');
    button.setAttribute('aria-label', '打开位置：' + item.title);
    button.onclick = async () => {
      message.textContent = '';
      try {
        await api.reveal(item.file);
      } catch (error) {
        if (button.isConnected) message.textContent = error.message;
      }
    };
    node.append(info, button);
    return node;
  }

  function render(items) {
    $('historyCount').textContent = items.length + ' 条记录';
    clear.disabled = !items.length;
    list.replaceChildren(
      ...(items.length
        ? items.map(row)
        : [element(document, 'div', 'empty-state glass', '暂无下载记录')]),
    );
    message.textContent = '';
    dirty = false;
  }

  async function load() {
    const version = ++revision;
    try {
      const items = await api.history();
      if (version === revision) render(items);
    } catch (error) {
      if (version !== revision) return;
      dirty = true;
      message.textContent = error.message;
    }
  }

  clear.onclick = async () => {
    clear.disabled = true;
    const version = ++revision;
    try {
      await api.clearHistory();
      if (revision === version) render([]);
      else await load();
    } catch (error) {
      if (revision === version) {
        clear.disabled = false;
        message.textContent = error.message;
      }
    }
  };

  return {
    show(back) {
      if (dirty || !back) return load();
    },
    invalidate() {
      revision++;
      dirty = true;
      if (!$('view-history').hidden) return load();
    },
  };
}
