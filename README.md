# Piku Down 1.7.2

Windows视频与音频下载工具，支持B站、X（Twitter）与YouTube。1.7.0起主程序改为Tauri2+Rust，界面沿用原有的单视频与批次下载。

## 下载

目前只提供Windows10／11 x64版本，包括安装版（文件名含`Setup`）与免安装版，可用`SHA256SUMS.txt`核对哈希。免安装版无需运行安装器，配置与下载组件仍写入当前账号的应用数据目录。

x86与ARM64暂无测试环境，暂停发布；Win7请继续使用1.6.3s兼容分支。

Tauri版使用独立配置目录，可与旧Electron版并存；首次启动会迁移旧版设置与下载历史，登录与Cookie需重新提供。

## 使用方式

1. **B站**：先在设置中扫码登录（左侧头像也可打开），未登录时可能被B站拒绝或只能获得较低画质。支持BV、av号、完整链接与b23.tv短链接；登录后可浏览收藏夹、稍后再看与观看历史。
2. **X与YouTube**：默认公开访问；需要账号权限时导入Cookie，见下节。
3. **单视频**：选择分P／视频、画质与输出格式（MP4、M4A、MP3）。MP4保留原始流，包括账号权限内的4K、HDR与高帧率；MP3为320kbps转码。
4. **批次**：每行一个链接（每次最多100行，队列最多300项），选择访问方式、画质上限与并发数后加入队列。每个链接只下载第一个分P／视频；重复链接（包括b23.tv与BV指向同一视频）自动跳过；同名文件自动加序号；画质上限内没有可用格式时使用最低画质。
5. 单视频与批次共用1～3个并发名额。暂停排程只停止派发新任务；可取消单项或全部，取消后清理该任务的暂存文件。默认保存到系统“视频”文件夹，可在设置中更改。

## X／YouTube Cookie

B站使用扫码登录，不需要Cookie。X与YouTube的公开内容直接下载；年龄限制、私人或会员视频、部分X敏感内容等需要账号权限时再导入Cookie。Cookie只沿用账号原有权限，不能绕过付费或DRM。

1. 在Chrome登录`x.com`或`youtube.com`，用[Get cookies.txt LOCALLY](https://chromewebstore.google.com/detail/get-cookiestxt-locally/cclelndahbckbenkjhflpdbgdldlbecc)以**Netscape**格式导出**当前网站**的cookies.txt（不要用Export All Cookies或JSON格式）。两个平台分别导出。
2. 在“设置→平台账号与下载组件”中，于对应平台点击“导入Cookie”。
3. 在解析页把访问方式切换为“使用登录状态”，再重新解析。

Cookie默认只在本次运行中使用；勾选“记住Cookie”后以Windows DPAPI加密保存在本机，取消勾选或“清除Cookie”即删除该副本，不影响浏览器登录与自行导出的原文件。Cookie只由本机程序和yt-dlp用于访问对应平台，不会上传。下载进行中不能更改Cookie。

| 情况 | 处理方式 |
| --- | --- |
| 已导入Cookie但仍失败 | 确认访问方式为“使用登录状态”并重新解析；确认浏览器中同一账号能观看该视频。 |
| 提示选择Netscape格式 | 在扩展中选择Netscape后重新导出，直接改扩展名无效。 |
| 提示没有登录状态，或以前可用现在失败 | Cookie已过期或不是在登录状态的页面导出，重新登录、导出并导入。 |

## 体积

| x64项目 | 大小 |
| --- | ---: |
| 免安装主程序 | 约5.93MiB |
| NSIS安装包 | 约2.36MiB |
| FFmpeg＋yt-dlp＋QuickJS（首次使用时下载） | 约98.07MiB |

下载组件不打包进主程序。系统缺少WebView2时，安装器会下载微软的引导程序，不捆绑浏览器引擎。

## 构建

`crates/piku-core`是不依赖GUI框架的Rust核心，负责平台API、账号、下载组件、任务调度、文件发布、设置与历史；`src-tauri`是Tauri桌面适配，`ui/tauri-bridge.js`衔接前端接口。旧Electron实现见[1.6.3源码](https://github.com/LinMou233/Piku-Down/tree/c8816c7ab7e887adf7c2399c744d681eaa6f2114)。

需要Rust的MSVC工具链、Visual Studio C++构建工具、Windows SDK、Node.js与pnpm。本轮工具链为Rust1.99.1、Tauri2.12.5、Tauri CLI2.12.4与Visual Studio2022。x86与ARM64的构建脚本（`build:x86`、`build:arm64`）保留，需另装对应的Rust target，产物未经测试，不随发行版提供。

```powershell
pnpm install --frozen-lockfile
pnpm start                     # 开发模式
cargo test -p piku-core
cargo clippy -p piku-down --all-targets -- -D warnings
node --test test/*.test.js
pnpm build:x64
```

主程序位于`target/<target>/release/piku-down.exe`，安装包位于`target/<target>/release/bundle/nsis`。Linux上可用`cargo-xwin`交叉编译：`pnpm tauri build --runner cargo-xwin --target x86_64-pc-windows-msvc`（需安装nsis、clang、lld与llvm）。

下载组件的版本与SHA256固定在Rust代码中，更新时需一并核对来源、许可与哈希：

- [yt-dlp2026.10.21](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.10.21)
- [QuickJS-NG0.17.0](https://github.com/quickjs-ng/quickjs/releases/tag/v0.17.0)（没有Windows ARM64构建，ARM64使用x86版）
- x64／x86的FFmpeg来自[ffmpeg-static](https://github.com/eugeneware/ffmpeg-static/releases)（b6.1.1／b4.4.1）
- ARM64的FFmpeg来自[BtbN月末构建](https://github.com/BtbN/FFmpeg-Builds/releases/tag/autobuild-2026-09-30-13-08)的n9.0.2 GPL版

组件许可与源码见各发行页。图标源图与多尺寸资源位于`resources`，生成脚本在`scripts`。作者：by @灵眸闪熠。

## 更新内容

### 1.7.2

- 暂时只发布x64版本；x86与ARM64在有测试环境前暂停发布。
- B站登录：网络错误或412风控不再被当成已退出，进行中的解析不受影响；扫码成功但暂时无法确认账号时仍保存登录，并在后台自动重新确认。
- 退出登录不再取消下载：有B站任务正在下载时提示等待或取消；排队中的B站任务与X／YouTube任务不受影响。
- 批次画质上限按实际高度判断，4K、8K、杜比视界不再被误放行；竖屏视频按短边计算。
- 批次遇到同名文件自动加序号（如“标题 (2)”）；单视频与批次任务同名时在下载前提示。
- 单视频任务优先于排队中的批次任务，排队期间解析结果不会过期。
- b23.tv短链接只在B站域名内展开；FFmpeg帧率检测只接受HTTPS或B站CDN地址。
- 修复开发模式（`pnpm start`）白屏。

### 1.7.1

- 修复B站头像被CDN拒绝（403）；访客状态不再请求nav或清空解析缓存。
- 启动失败（如缺少WebView2）与内部错误改为弹窗说明；失败的命令与任务写入配置目录下的`piku.log`（不含Cookie），组件失败信息附带yt-dlp／FFmpeg的错误行。
- 取消运行中的任务会立即显示“正在取消并清理”。
- 窗口动效与最大化状态只发给对应窗口；标题栏双击最大化／还原；文件对话框以主窗口为父窗口；窗口底色跟随主题。
- 设置读写时校验取值；组件的SHA256校验结果按大小与修改时间缓存。
- FAT32目录超过4GB时提前提示，不支持硬链接时直接以不替换方式改名发布；启动时清理超过24小时的`.bilidown-`遗留暂存目录。
- HEVC以`hvc1`标记写入MP4，完成提示显示检测到的编码。
- ARM64 FFmpeg改用BtbN月末保留构建（9.0分支）。
- 修复YouTube等分段下载（常见于4K／HDR）进度停在0；分段并发4路下载。

### 1.7.0

- 主程序迁移至Tauri2+Rust，不再启动Electron或Node.js进程。
- 单视频与批次共用1～3个并发名额，每项任务独立取消、暂存与清理；失败或取消的任务可重新提交。
- NTFS使用硬链接快速发布；跨卷与FAT32先完整复制到目标卷暂存，再以不覆盖的方式发布。
- 下载组件固定版本并校验SHA256，首次使用时下载。

## 验证记录

以下为1.7.1发行构建的验证记录（2026-11-02，Windows11 Pro for Workstations 10.0.26300 x64，基线为1.6.3的c8816c7）。

| 检查 | 结果 |
| --- | --- |
| Rust核心测试 | 50项通过 |
| 前端JavaScript回归 | 34项通过 |
| 真实FAT32文件测试 | 9项通过（含NTFS↔FAT32、竞争、磁盘不足注入、取消与清理） |
| 格式与Clippy | 通过（all-targets，-D warnings） |
| 三架构构建 | 6个EXE的版本、PE架构与哈希核对通过 |
| x64成品GUI | NTFS与FAT32上BV、b23.tv、X、YouTube混合下载，输出全长解码通过；另覆盖暂停／继续、并发调整、Cookie下载、打开文件位置、重启后历史与关闭时清理 |

x64主程序SHA256：`92BBCD76A534C75DD0246E4D1E223AA95977A1C13E548A16BDE5BA643B8C7A82`

## 已知限制与待测

- 队列不支持重启恢复或断点续传；异常退出遗留的暂存目录在下次启动时清理。
- FAT32单文件上限4GB。
- MP4保留源编码，HEVC／AV1能否播放取决于播放器。
- 可用画质取决于片源与账号权限，无法绕过会员、付费或DRM限制；仅下载你有权保存的内容。
- 待测：exFAT与网络共享目录；成品传输中取消与单视频、批次混合并发的GUI复验；B站收藏、稍后再看、全部分P等功能的逐项GUI验收。

反馈问题时请注明系统版本、架构、安装版或免安装版、文件系统、来源平台、重现步骤与错误提示；不要附上Cookie或未遮挡的截图。

<details>
<summary>1.6.3及更早版本</summary>

Electron版的完整说明见[1.6.3源码](https://github.com/LinMou233/Piku-Down/tree/c8816c7ab7e887adf7c2399c744d681eaa6f2114)中的README。

- **1.6.3**：失败或取消的批次链接可直接重新加入；收尾阶段的取消等待原任务结果；发布后清理失败时保留完成状态并显示“清理警告”。
- **1.6.2**：批次下载队列；FAT32等不支持硬链接的目录改为先复制暂存再以不覆盖方式发布。
- **1.6.1**：B站DASH音视频并行下载；连续15秒无数据时切换备用源；跨分区先完整复制再发布；画质接口结果缓存60秒；修复b23.tv短链接展开。
- **1.6.0**：支持X与YouTube（yt-dlp），Cookie导入与可选加密保存。
- **1.5.x**：游客模式；性能模式与拖拽弹性动效；默认保存到系统“视频”文件夹；解析后可返回首页；ARM64改为提供安装版、免安装EXE与ZIP。

1.6.0界面截图：

![平台账号与Cookie设置](docs/images/1.6.0/platform-settings.png)

![视频解析界面](docs/images/1.6.0/parse.png)

</details>
