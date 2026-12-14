const $ = (id) => document.getElementById(id);
let generation = 0;
let timer;

function stop() {
  clearTimeout(timer);
  generation++;
}

const messages = {
  86101: '等待扫码',
  86090: '请在手机上确认',
  86038: '二维码已过期，请刷新',
};

async function poll(key, current) {
  if (current !== generation) return;
  let delay = 1800;
  try {
    const result = await login.poll(key);
    if (current !== generation) return;
    if (result.code === 0) {
      $('loginStatus').textContent = '登录成功';
      return;
    }
    $('loginStatus').textContent = messages[result.code] || result.message || '请刷新二维码';
    if (result.code === 86038) return;
  } catch (error) {
    if (current !== generation) return;
    $('loginStatus').textContent = error.message;
    delay = 2500;
  }
  timer = setTimeout(() => poll(key, current), delay);
}

async function refresh() {
  stop();
  const current = generation;
  $('refreshQr').disabled = true;
  $('loginQr').hidden = true;
  $('qrPlaceholder').hidden = false;
  $('qrPlaceholder').textContent = '正在生成二维码…';
  $('loginStatus').textContent = '';
  try {
    const qr = await login.qr();
    if (current !== generation) return;
    $('loginQr').src = qr.image;
    $('loginQr').hidden = false;
    $('qrPlaceholder').hidden = true;
    $('loginStatus').textContent = messages[86101];
    timer = setTimeout(() => poll(qr.key, current), 1800);
  } catch (error) {
    if (current !== generation) return;
    $('qrPlaceholder').textContent = '二维码加载失败';
    $('loginStatus').textContent = error.message;
  } finally {
    if (current === generation) $('refreshQr').disabled = false;
  }
}

$('refreshQr').onclick = refresh;
$('loginClose').onclick = async () => {
  stop();
  try {
    await login.close();
  } catch (error) {
    $('loginStatus').textContent = error.message;
    $('refreshQr').disabled = false;
  }
};
window.addEventListener('beforeunload', stop);
refresh();
