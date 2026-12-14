const palette = {
  light: ['#e7ebf2', '#eddfd4', '#d4e6db', '#e1d8ef', '#d7e4f5'],
  dark: ['#171a24', '#28201f', '#1b2925', '#262034', '#1c2737'],
};
const oldColors = ['#f3f5fa', '#f4eee9', '#e9f1ed', '#eeebf7', '#e8eff8'];

// 写入串行化。滑块拖动只保存最后一次变更，关闭窗口前等当前写入完成。
export function createSettingsWriter(api, onError) {
  let pending = {};
  let timer;
  let saving = Promise.resolve();
  function flush() {
    clearTimeout(timer);
    if (!Object.keys(pending).length) return saving;
    const changes = pending;
    pending = {};
    saving = saving.then(() => api.saveSettings(changes)).catch((error) => onError(error));
    return saving;
  }
  function save(changes, immediate = false) {
    Object.assign(pending, changes);
    clearTimeout(timer);
    if (immediate) return flush();
    timer = setTimeout(flush, 200);
  }
  return { save, flush };
}

export function createSettings({ document, window, api, folders }) {
  const $ = (id) => document.getElementById(id);
  const root = document.documentElement;
  const swatches = document.querySelectorAll('[data-color]');
  const reduced = window.matchMedia('(prefers-reduced-motion: reduce)');
  const showError = (error) => {
    $('settingsStatus').textContent = error.message;
  };
  const writer = createSettingsWriter(api, showError);
  const state = {
    theme: api.initialTheme,
    performance: api.initialPerformance,
    mode: 'color',
    color: palette.light[0],
    darkColor: palette.dark[0],
    blur: 12,
    collapsed: false,
  };
  let loading = true;
  const initialEdits = {};
  let wallpaper;
  let wallpaperVersion = 0;

  function change(key, value, immediate = false) {
    state[key] = value;
    if (loading) initialEdits[key] = value;
    $('settingsStatus').textContent = '';
    writer.save({ [key]: value }, immediate);
  }

  function applyEffects() {
    const performance = api.legacy || !!state.performance;
    root.dataset.dragEffects = String(!performance);
    root.dataset.performance = String(performance);
    $('performanceMode').checked = performance;
    $('performanceMode').disabled = !!api.legacy;
    if (performance || reduced.matches) {
      document.getAnimations().forEach((animation) => animation.cancel());
      $('accountCard').hidden = $('avatar').getAttribute('aria-expanded') !== 'true';
    }
    window.dispatchEvent(new Event('piku-effects-change'));
  }

  const colorKey = () => (state.theme === 'dark' ? 'darkColor' : 'color');
  function applyColor() {
    $('backgroundColor').value = document.body.style.backgroundColor = state[colorKey()];
  }

  function applyTheme() {
    const dark = state.theme === 'dark';
    root.dataset.theme = state.theme;
    const button = $('themeToggle');
    button.title = dark ? '切换到浅色模式' : '切换到深色模式';
    button.setAttribute('aria-label', button.title);
    button.setAttribute('aria-pressed', String(dark));
    swatches.forEach((node, i) => {
      node.dataset.color = palette[state.theme][i];
      node.style.setProperty('--swatch', node.dataset.color);
    });
    applyColor();
  }

  function applyCollapse() {
    document.body.classList.toggle('collapsed', state.collapsed);
    $('collapse').setAttribute('aria-expanded', String(!state.collapsed));
    $('collapse').setAttribute('aria-label', state.collapsed ? '展开侧栏' : '收起侧栏');
    $('collapseIcon').textContent = state.collapsed ? '›' : '‹';
  }

  function applyBlur() {
    $('wallpaperLayer').style.filter = `blur(${state.blur}px)`;
    $('backgroundBlur').value = state.blur;
    $('blurValue').textContent = state.blur + ' px';
  }

  function applyBackground() {
    const custom = state.mode === 'wallpaper';
    $('backgroundMode').value = state.mode;
    $('colorControls').hidden = custom;
    $('wallpaperControls').hidden = !custom;
    document.body.classList.toggle('has-wallpaper', custom && !!wallpaper);
    $('wallpaperLayer').style.backgroundImage =
      custom && wallpaper ? 'url(' + JSON.stringify(wallpaper) + ')' : 'none';
  }

  async function loadWallpaper() {
    if (state.mode !== 'wallpaper' || wallpaper) return;
    const revision = ++wallpaperVersion;
    try {
      const saved = await api.wallpaper();
      if (revision !== wallpaperVersion) return;
      wallpaper = saved;
      applyBackground();
    } catch (error) {
      if (revision === wallpaperVersion && state.mode === 'wallpaper') showError(error);
    }
  }

  async function init() {
    try {
      const saved = await api.settings();
      const color = palette.light[oldColors.indexOf(saved.color)] || saved.color;
      Object.assign(state, saved, color ? { color } : {}, initialEdits);
      if (!folders.get()) folders.set(saved.downloadDir);
    } catch (error) {
      showError(error);
    } finally {
      loading = false;
    }
    applyEffects();
    applyTheme();
    applyCollapse();
    applyBlur();
    applyBackground();
    await loadWallpaper();
  }

  $('themeToggle').onclick = () => {
    change('theme', state.theme === 'dark' ? 'light' : 'dark', true);
    applyTheme();
  };
  $('collapse').onclick = () => {
    change('collapsed', !state.collapsed);
    applyCollapse();
  };
  $('performanceMode').onchange = () => {
    change('performance', $('performanceMode').checked, true);
    applyEffects();
  };
  $('backgroundMode').onchange = () => {
    change('mode', $('backgroundMode').value);
    applyBackground();
    return loadWallpaper();
  };
  $('backgroundBlur').oninput = () => {
    change('blur', Number($('backgroundBlur').value));
    applyBlur();
  };
  $('importWallpaper').onclick = async () => {
    const revision = ++wallpaperVersion;
    $('importWallpaper').disabled = true;
    try {
      const image = await api.importWallpaper();
      if (image && revision === wallpaperVersion) {
        wallpaper = image;
        change('mode', 'wallpaper');
        applyBackground();
      }
    } catch (error) {
      showError(error);
    } finally {
      $('importWallpaper').disabled = false;
    }
  };
  function chooseColor(color) {
    change(colorKey(), color);
    applyColor();
  }
  $('backgroundColor').oninput = () => chooseColor($('backgroundColor').value);
  for (const swatch of swatches) swatch.onclick = () => chooseColor(swatch.dataset.color);
  reduced.addEventListener('change', applyEffects);
  return { init, flush: writer.flush };
}
