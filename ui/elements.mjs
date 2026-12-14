export function element(document, tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export function option(document, text, value) {
  const node = element(document, 'option', '', text);
  node.value = String(value);
  return node;
}

export function coverUrl(value, biliOnly = false) {
  if (!value) return '';
  try {
    const url = new URL(
      String(value)
        .replace(/^http:/, 'https:')
        .replace(/^\/\//, 'https://'),
    );
    if (url.protocol !== 'https:' || url.username || url.password) return '';
    const host = url.hostname;
    if (host.endsWith('.hdslb.com')) return url.href;
    if (
      !biliOnly &&
      (host.endsWith('.ytimg.com') || ['pbs.twimg.com', 'video.twimg.com'].includes(host))
    ) {
      return url.href;
    }
  } catch {
    return '';
  }
  return '';
}

export function platformName(platform) {
  return { x: 'X', youtube: 'YouTube' }[platform] || 'B站';
}

export function createFolders(document, api) {
  const $ = (id) => document.getElementById(id);
  let folder;
  function set(path) {
    folder = path;
    $('folderName').textContent = $('batchFolderName').textContent = path || 'Windows 视频文件夹';
  }
  $('folder').onclick = async () => {
    $('folder').disabled = true;
    try {
      const selected = await api.folder();
      if (selected) set(selected);
    } catch (error) {
      $('settingsStatus').textContent = error.message;
    } finally {
      $('folder').disabled = false;
    }
  };
  return { get: () => folder, set };
}
