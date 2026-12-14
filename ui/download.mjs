import { coverUrl, option, platformName } from './elements.mjs';

const lockedDuringDownload = [
  'url',
  'download',
  'parse',
  'parseHome',
  'page',
  'quality',
  'filename',
  'downloadKind',
  'audioOutput',
  'accessMode',
];

function completionText({ video, warning }) {
  const details = ['下载完成'];
  if (video?.width && video?.height) details.push(`${video.width}×${video.height}`);
  if (video?.fps) details.push(`${video.fps} fps`);
  if (video?.codec) details.push(video.codec.toUpperCase());
  if (warning) details.push(warning);
  return details.join(' · ');
}

function formatOption(document, format, external) {
  const fps = !external && format.fps >= 49 ? ` · ${Math.round(format.fps)} fps` : '';
  const text = format.label + fps + (format.available ? '' : '（不可用）');
  const node = option(document, text, format.id);
  node.disabled = !format.available;
  return node;
}

function showCover(image, fallback, url) {
  const src = coverUrl(url);
  image.onload = image.onerror = null;
  image.removeAttribute('src');
  image.hidden = true;
  fallback.hidden = false;
  fallback.textContent = src ? '正在加载封面…' : '暂无封面';
  if (!src) return;
  image.onload = () => {
    image.hidden = false;
    fallback.hidden = true;
  };
  image.onerror = () => {
    image.hidden = true;
    fallback.hidden = false;
    fallback.textContent = '封面加载失败';
  };
  image.src = src;
}

export function createDownloadView({ document, api, folders, onSaved }) {
  const $ = (id) => document.getElementById(id);
  const status = (text) => {
    $('status').textContent = text;
  };
  const quality = $('quality');
  const kind = $('downloadKind');
  const page = $('page');
  const audioOption = kind.querySelector('[value=audio]');
  const videoOption = kind.querySelector('[value=video]');
  const progress = $('progress');
  const progressText = $('progressText');
  let video, selection, operation, savedFile;
  let parseVersion = 0;

  const busy = () => !!operation?.pending;

  function canDownload() {
    if (busy() || !selection?.ready || selection.page !== video.pages[Number(page.value)]) return false;
    if (kind.value === 'audio') return selection.audio;
    const chosen = quality.selectedOptions[0];
    return !!chosen && !chosen.disabled;
  }

  function updateKind() {
    const audio = kind.value === 'audio';
    $('audioOutputLabel').hidden = !audio;
    $('qualityLabel').hidden = audio;
    $('download').textContent = audio ? '下载音频' : '开始下载';
    $('download').disabled = !canDownload();
  }

  function clearOutput() {
    savedFile = undefined;
    operation = undefined;
    progress.value = 0;
    progressText.textContent = '';
    $('reveal').hidden = $('reveal').disabled = true;
    $('cancel').hidden = true;
    $('cancel').disabled = false;
  }

  function clearFormats() {
    selection = undefined;
    quality.replaceChildren();
    audioOption.disabled = true;
    kind.disabled = $('audioOutput').disabled = $('download').disabled = true;
  }

  async function loadFormats() {
    if (busy() || !video) return;
    clearOutput();
    clearFormats();
    const part = video.pages[Number(page.value)];
    if (!part) {
      status('没有可下载的视频');
      return;
    }
    // 每次切换分 P 都创建独立选择记录。旧请求完成时只比较记录身份。
    const current = { page: part, ready: false };
    selection = current;
    $('filename').value = video.title + (video.pages.length > 1 ? ` - P${part.page} ${part.part}` : '');
    status('正在获取清晰度…');
    try {
      const formats = await api.formats(video.bvid, part.cid);
      if (current !== selection) return;
      const available = formats.video.find((format) => format.available);
      quality.replaceChildren(...formats.video.map((f) => formatOption(document, f, video.platform)));
      if (available) quality.value = String(available.id);
      current.audio = !!formats.audio;
      current.ready = true;
      audioOption.disabled = !current.audio;
      videoOption.disabled = !available;
      videoOption.textContent = current.audio ? '视频（含音频）' : '仅视频';
      if (!current.audio) kind.value = 'video';
      else if (!available) kind.value = 'audio';
      kind.disabled = $('audioOutput').disabled = false;
      updateKind();
      status(available ? '解析完成' : current.audio ? '仅音频可用' : '没有可用格式');
    } catch (error) {
      if (current === selection) status(error.message);
    }
  }

  function reset({ clearInput = false } = {}) {
    if (busy()) return;
    parseVersion++;
    video = undefined;
    clearOutput();
    clearFormats();
    $('result').hidden = $('parseHome').hidden = true;
    $('parse').disabled = false;
    if (clearInput) {
      $('url').value = '';
      kind.value = 'video';
      $('audioOutput').value = 'm4a';
    }
    $('title').textContent = $('owner').textContent = $('filename').value = '';
    page.replaceChildren();
    showCover($('videoCover'), $('coverFallback'));
    updateKind();
    status('准备就绪');
  }

  async function parse() {
    if (busy()) return;
    reset();
    const current = parseVersion;
    $('parse').disabled = true;
    status('正在解析视频…');
    try {
      const result = await api.parse($('url').value.trim(), { access: $('accessMode').value });
      if (current !== parseVersion) return;
      if (!result.pages?.length) throw new Error('没有可下载的视频');
      video = result;
      $('title').textContent = video.title;
      $('owner').textContent = [platformName(video.platform), video.owner].filter(Boolean).join(' · ');
      $('pageLabel').textContent = video.platform ? '选择视频' : '选择分 P';
      $('formatHint').textContent = video.platform
        ? 'MP4 保留原始帧率。M4A 使用 AAC 编码。'
        : 'MP4 保留原始帧率。';
      showCover($('videoCover'), $('coverFallback'), video.cover);
      const prefix = video.platform ? '视频 ' : 'P';
      page.replaceChildren(
        ...video.pages.map((p, i) => option(document, `${prefix}${p.page} · ${p.part}`, i)),
      );
      $('result').hidden = false;
      $('parseHome').hidden = $('view-parse').hidden;
      await loadFormats();
    } catch (error) {
      if (current === parseVersion) status(error.message);
    } finally {
      if (current === parseVersion && !busy()) $('parse').disabled = false;
    }
  }

  async function download() {
    if (!canDownload()) return;
    clearOutput();
    const current = { pending: true, started: false, cancelling: false };
    operation = current;
    for (const id of lockedDuringDownload) $(id).disabled = true;
    status('正在下载…');
    try {
      const folder = folders.get() || (await api.settings()).downloadDir;
      if (!folder) throw new Error('请先选择保存目录');
      if (api.newTaskId) current.taskId = await api.newTaskId();
      current.started = true;
      $('cancel').hidden = false;
      const result = await api.download({
        taskId: current.taskId,
        folder,
        bvid: video.bvid,
        cid: selection.page.cid,
        qn: video.platform ? quality.value : Number(quality.value),
        kind: kind.value,
        audioFormat: $('audioOutput').value,
        title: $('filename').value,
      });
      savedFile = result.file;
      progress.value = 100;
      progressText.textContent = '已保存：' + savedFile;
      $('reveal').hidden = $('reveal').disabled = false;
      status(completionText(result));
      onSaved();
    } catch (error) {
      progress.value = 0;
      if (!current.cancelling && !current.cancelled) progressText.textContent = '';
      if (!current.cancelled) status(error.message);
    } finally {
      current.pending = false;
      for (const id of lockedDuringDownload) $(id).disabled = false;
      $('cancel').hidden = true;
      $('cancel').disabled = false;
      updateKind();
    }
  }

  async function cancel() {
    const current = operation;
    if (!current?.pending || !current.started || current.cancelling) return;
    current.cancelling = true;
    $('cancel').disabled = true;
    const previousText = progressText.textContent;
    progressText.textContent = '正在取消并清理…';
    try {
      const result = await api.cancel(current.taskId);
      if (operation !== current || savedFile) return;
      if (result?.cancelled) {
        current.cancelled = true;
        status('下载已取消');
        progress.value = 0;
        progressText.textContent = '临时文件已清理';
      } else {
        progressText.textContent = current.pending ? previousText : '';
      }
    } catch (error) {
      if (operation !== current || savedFile) return;
      status(error.message);
      progressText.textContent = current.pending ? previousText : '';
    } finally {
      current.cancelling = !!current.cancelled;
      if (operation === current) $('cancel').disabled = !!current.cancelled;
    }
  }

  async function reveal() {
    const file = savedFile;
    if (!file || $('reveal').hidden) return;
    try {
      await api.reveal(file);
    } catch (error) {
      if (savedFile === file) status(error.message);
    }
  }

  api.onProgress(({ source, taskId, label, received, total }) => {
    if (!taskId && !$('view-settings').hidden) $('externalStatus').textContent = label;
    if (!busy() || !operation.started || operation.cancelling || source === 'batch') return;
    if (operation.taskId && operation.taskId !== taskId) return;
    const mb = (bytes) => (bytes / 1048576).toFixed(1);
    if (total) {
      progress.value = Math.min(100, (received / total) * 100);
      progressText.textContent = `${label} · ${mb(received)} / ${mb(total)} MB`;
    } else if (received) {
      progress.removeAttribute('value');
      progressText.textContent = `${label} · 已下载${mb(received)} MB`;
    } else {
      progress.value = 0;
      progressText.textContent = label;
    }
  });

  $('parseHome').onclick = () => {
    reset({ clearInput: true });
    $('url').focus({ preventScroll: true });
  };
  $('url').onkeydown = (event) => {
    if (event.key === 'Enter' && !event.isComposing && !$('parse').disabled) return parse();
  };
  $('url').oninput = () => {
    if (video || $('parse').disabled) reset();
  };
  $('accessMode').onchange = () => {
    reset();
    $('accessHint').textContent =
      $('accessMode').value === 'session'
        ? 'X、YouTube 使用已导入的 Cookie。'
        : 'X、YouTube 使用公开访问。';
  };
  $('parse').onclick = parse;
  page.onchange = loadFormats;
  kind.onchange = quality.onchange = updateKind;
  $('download').onclick = download;
  $('cancel').onclick = cancel;
  $('reveal').onclick = reveal;
  $('download').disabled = true;
  function invalidateAccess(platform) {
    if (!busy() && $('accessMode').value === 'session' && video?.platform === platform) reset();
  }

  return { parse, reset, busy, invalidateAccess };
}
