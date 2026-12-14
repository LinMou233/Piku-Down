const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..');
const input = path.join(root, 'ui');
const output = path.join(root, '.tauri-ui');

function prepareHtml(source) {
  // 打包时由 tauri.conf.json 提供包含 IPC 来源的 CSP。
  return source
    .replace(/<meta\s+http-equiv="Content-Security-Policy"[^>]*>\s*/i, '')
    .replaceAll('../resources/', 'resources/');
}

function prepare(out = output) {
  fs.mkdirSync(out, { recursive: true });
  for (const name of fs.readdirSync(input)) {
    if (!/\.(?:html|m?js|css)$/.test(name)) continue;
    const source = path.join(input, name);
    const dest = path.join(out, name);
    if (name.endsWith('.html')) fs.writeFileSync(dest, prepareHtml(fs.readFileSync(source, 'utf8')));
    else fs.copyFileSync(source, dest);
  }
  const icons = path.join('resources', 'icons');
  fs.mkdirSync(path.join(out, icons), { recursive: true });
  for (const size of [32, 64]) {
    const resource = path.join(icons, `icon-${size}.png`);
    fs.copyFileSync(path.join(root, resource), path.join(out, resource));
  }
}

if (require.main === module) {
  prepare();
  console.log('前端文件已更新');
}
module.exports = { prepare };
