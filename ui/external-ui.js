export function createExternalSettings(document, api, downloads, arch) {
  const $ = (id) => document.getElementById(id);
  const platforms = ['x', 'youtube'];
  const status = $('externalStatus');
  const install = $('externalInstall');
  let revision = 0;
  let accounts = {};
  let installing = false;
  let runtimeRevision = 0;

  function showAccounts(next) {
    accounts = next;
    for (const platform of platforms) {
      const state = accounts[platform];
      const saved = state.persistent ? '已加密保存' : '仅本次使用';
      $(platform + 'AccountState').textContent =
        state.error || (state.saved ? saved : '未导入 Cookie');
      $(platform + 'Clear').disabled = !state.saved && !state.error;
      $(platform + 'Remember').checked = state.persistent;
    }
  }

  function showRuntime(runtime) {
    const text = runtime.installed ? '已就绪' : '首次使用时准备';
    $('externalRuntimeState').textContent = runtime.reason || text + ' · ' + runtime.version;
    install.disabled = !runtime.supported || runtime.installed;
    install.textContent = runtime.installed ? '组件已就绪' : '准备下载组件';
  }

  async function refresh() {
    const before = ++revision;
    const runtimeAtRead = runtimeRevision;
    try {
      const state = await api.externalState();
      if (before !== revision) return;
      showAccounts(state.accounts);
      if (!installing && runtimeRevision === runtimeAtRead) showRuntime(state.runtime);
    } catch (error) {
      if (before === revision) status.textContent = error.message;
    }
  }

  async function update(platform, action, message, { sessionChanged = true } = {}) {
    const before = ++revision;
    const remember = $(platform + 'Remember');
    const buttons = [$(platform + 'Clear'), $(platform + 'Import'), remember];
    for (const button of buttons) button.disabled = true;
    status.textContent = '';
    try {
      const result = await action();
      if (!result) return;
      if (sessionChanged) downloads.invalidateAccess(platform);
      if (before === revision) {
        showAccounts(result);
        status.textContent = message;
      }
    } catch (error) {
      remember.checked = !!accounts[platform]?.persistent;
      if (before === revision) status.textContent = error.message;
    } finally {
      for (const button of buttons) button.disabled = false;
      const state = accounts[platform];
      $(platform + 'Clear').disabled = !state?.saved && !state?.error;
      if (before !== revision) await refresh();
    }
  }

  for (const platform of platforms) {
    const remember = $(platform + 'Remember');
    $(platform + 'Import').onclick = () =>
      update(
        platform,
        () => api.externalImport(platform, { remember: remember.checked }),
        'Cookie 已导入',
      );
    $(platform + 'Clear').onclick = () =>
      update(platform, () => api.externalClear(platform), 'Cookie 已清除');
    remember.onchange = () => {
      if (!accounts[platform]?.saved && !accounts[platform]?.persistent) return;
      const checked = remember.checked;
      return update(
        platform,
        () => api.externalRemember(platform, checked),
        checked ? '已加密保存' : '仅本次使用',
        { sessionChanged: false },
      );
    };
  }

  install.onclick = async () => {
    if (install.disabled) return;
    installing = install.disabled = true;
    status.textContent = '';
    try {
      showRuntime(await api.externalInstall());
      status.textContent = '下载组件已就绪';
    } catch (error) {
      install.disabled = false;
      status.textContent = error.message;
    } finally {
      installing = false;
      runtimeRevision++;
    }
  };

  if (arch && arch !== 'x64') {
    $('buildNotice').hidden = false;
    $('buildNotice').textContent = (arch === 'ia32' ? 'x86' : arch.toUpperCase()) + ' 版';
  }
  return { refresh };
}
