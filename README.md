# Piku Down 1.7.3

Windows 视频与音频下载工具，支持 B站、X 和 YouTube。原作者 @灵眸闪熠。

## 使用

解压 Windows x64 免安装包，将 `piku-down.exe` 与 `WebView2Loader.dll` 放在同一目录，双击主程序。运行需要 WebView2。首次下载时会自动准备所需组件，也可在设置里提前安装。

- **单视频**　粘贴链接、BV 或 av 号，选择分 P、画质与输出格式。MP4 保留源编码，音频可选 M4A 或 320 kbps MP3。
- **批次**　每行一个链接，每次最多 100 行，队列最多 300 项。每项下载第一个分 P，按短边选择上限内最高画质。没有符合条件的档位时选最低档。
- **调度**　单视频与批次共用 1～3 个名额，单视频优先。暂停只停止派发新批次任务。取消会清理暂存文件，已经保存的成品会保留。
- **文件**　单视频遇到重名时可改名，批次自动加序号。异常退出后，下次启动会检查下载目录与近期历史目录，只清理带本程序标记、超过 24 小时未修改的暂存目录。队列不会跨重启恢复。

## 账号

B站可在设置里扫码登录，登录后可以浏览收藏夹、稍后再看和观看历史。可用画质取决于片源和账号权限。

X 和 YouTube 默认公开访问。需要登录时，分别导出对应网站的 Netscape 格式 `cookies.txt`，在设置里导入，再在解析页选择“使用登录状态”。Cookie 默认仅本次运行使用。勾选“记住 Cookie”后由 Windows DPAPI 加密保存，取消勾选会移除加密副本，当前选择仍可使用。

设置与历史沿用 `%APPDATA%\local.piku.down.tauri`。首次启动可从旧 Electron 配置迁移设置和历史。

## 1.7.3 更新

- 后端按账号、平台、传输、排程和文件发布拆分。批次一次性入列，同一份 DASH 数据可供多个画质共享。
- 下载组件各自校验，避免重复安装。断流时关闭原文件再切换来源，写盘错误直接返回。
- 前端只更新发生变化的任务和统计值。切换分 P、账号或二维码后，延迟返回的旧结果会被丢弃。
- 保留原有界面、配置格式和依赖版本。[历次发行记录](docs/CHANGELOG.md)

## 构建与测试

`crates/piku-core` 提供不依赖界面框架的 Rust 核心。`src-tauri` 对接桌面窗口，`ui/tauri-bridge.js` 负责前后端通信。标准 Windows 构建使用 Rust MSVC 工具链、Visual Studio C++ 构建工具、Windows SDK、Node.js 和 pnpm。

```powershell
pnpm install --frozen-lockfile
pnpm start
pnpm build:x64
```

x64 构建输出到 `target/x86_64-pc-windows-msvc/release`，NSIS 安装包位于该目录下的 `bundle/nsis`。这次提供的免安装包用 Rust 1.99.1 与 LLVM-MinGW 编译。

```powershell
node scripts/prepare-tauri.cjs
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
node --test test/*.test.js
pnpm bench
```

可选的 Windows 媒体测试会生成两秒样片，在本机 HTTP 服务上测试两种下载路径、三种输出格式、重复文件名和中途取消。把下列目录改为包含对应版本 `ffmpeg.exe`、`yt-dlp.exe` 与 `qjs.exe` 的文件夹。

```powershell
$env:PIKU_TEST_TOOLS = 'D:\piku-test-tools'
$env:NO_PROXY = 'localhost,127.0.0.1'
cargo test --locked -p piku-core --test local_media -- --ignored
```

## 本机验证

Windows x64 本地测试通过 111 项核心测试、2 项桌面测试、1 项媒体集成测试与 65 项前端测试。已用隔离配置检查桌面版启动、入列去重、取消与深色主题。

| 测项 | 1.7.2 | 1.7.3 |
| --- | ---: | ---: |
| 100 条混合链接入列 | 45.347 ms | 0.772 ms |
| 已有 300 条历史时新增一条 | 126.376 ms | 7.080 ms |
| 300 项队列下 10,000 次更新与统计 | 100.885 ms | 1.326 ms |

同一台电脑，Rust 使用 release 构建，前端使用 Node.js 24。每轮预热后取 11 次的中位数，表中列出三轮结果的中位数。入列时保持暂停，前端仅测数据模型，不含网页渲染或网络传输。

复测时将 `crates/piku-core/examples/bench.rs` 复制到原版相同位置，分别运行 `cargo run --release -p piku-core --example bench`。前端可用 `node scripts/bench-batch.cjs 原版项目目录` 同时比较两个版本并核对累计进度。

## 下载组件

版本与 SHA256 固定在 `crates/piku-core/src/runtime.rs`，以下发行页提供对应源码和许可。

- [yt-dlp2026.10.21](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.10.21)
- [QuickJS-NG0.17.0](https://github.com/quickjs-ng/quickjs/releases/tag/v0.17.0)（没有Windows ARM64构建，ARM64使用x86版）
- x64／x86的FFmpeg来自[ffmpeg-static](https://github.com/eugeneware/ffmpeg-static/releases)（b6.1.1／b4.4.1）
- ARM64的FFmpeg来自[BtbN月末构建](https://github.com/BtbN/FFmpeg-Builds/releases/tag/autobuild-2026-09-30-13-08)的n9.0.2 GPL版
