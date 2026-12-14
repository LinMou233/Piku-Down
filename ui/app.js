import { createAccount } from './account.mjs';
import { createDownloadView } from './download.mjs';
import { createFolders } from './elements.mjs';
import { createExternalSettings } from './external-ui.js';
import { createHistory } from './history.mjs';
import { createLibrary } from './library.mjs';
import { createNavigation } from './navigation.mjs';
import { createSettings } from './settings.mjs';

const { bili: api, createGuestNotice, PikuBatch, downloadEvents, externalEvents } = window;
const $ = (id) => document.getElementById(id);
const folders = createFolders(document, api);
const history = createHistory(document, api);
const settings = createSettings({ document, window, api, folders });
const downloads = createDownloadView({ document, api, folders, onSaved: history.invalidate });
const external = createExternalSettings(document, api, downloads, externalEvents.arch);
const navigation = createNavigation(document, window, (view, back) => {
  account.close();
  if (view === 'history') history.show(back);
  if (view === 'library' && back) library.restore();
  if (view === 'settings') external.refresh();
});
const library = createLibrary({ document, api, navigation, downloads });
const account = createAccount({
  document,
  window,
  api,
  library,
  notify: createGuestNotice($('guestNotice')),
});
PikuBatch.createBatchView(document, api, downloadEvents, folders.get, folders.set, history.invalidate);

function showWindowState({ maximized }) {
  const button = $('windowMaximize');
  button.title = maximized ? '还原' : '最大化';
  button.setAttribute('aria-label', button.title + '窗口');
  button.classList.toggle('restoring', maximized);
}

function reportWindowError(error) {
  $('windowQuote').textContent = error.message;
}
$('windowMinimize').onclick = () => api.windowAction('minimize').catch(reportWindowError);
$('windowMaximize').onclick = () =>
  api.windowAction('maximize').then(showWindowState).catch(reportWindowError);
$('windowClose').onclick = async () => {
  $('windowClose').disabled = true;
  try {
    await settings.flush();
    await api.windowAction('close');
  } catch (error) {
    $('windowClose').disabled = false;
    reportWindowError(error);
  }
};
api.onWindowState(showWindowState);
api
  .windowState()
  .then((state) => {
    showWindowState(state);
    $('windowQuote').textContent = state.title.replace(/^Piku Down · /, '');
  })
  .catch(reportWindowError);

settings.init();
account.init();
