use crate::process::Progress;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tokio::{io::AsyncWriteExt, sync::Mutex};
use tokio_util::sync::CancellationToken;
const VERSION: &str = "2026.10.21";
#[derive(Clone, Copy)]
enum Kind {
    Executable,
    Gzip,
    Zip,
}

struct Asset {
    gate: Mutex<()>,
    // 下载锁与校验缓存分离，读取状态不必等待网络。
    checked: Mutex<Option<Stamp>>,
    name: &'static str,
    url: String,
    hash: &'static str,
    raw: &'static str,
    kind: Kind,
    max: u64,
}
pub struct Runtime {
    root: PathBuf,
    client: reqwest::Client,
    assets: Vec<Asset>,
}
fn asset(
    name: &'static str,
    url: String,
    hash: &'static str,
    raw: &'static str,
    kind: Kind,
    max: u64,
) -> Asset {
    Asset {
        gate: Mutex::new(()),
        checked: Mutex::new(None),
        name,
        url,
        hash,
        raw,
        kind,
        max,
    }
}
fn digest(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}
type Stamp = (u64, SystemTime);

fn extract_and_verify(
    archive: PathBuf,
    destination: PathBuf,
    kind: Kind,
    expected: &str,
) -> Result<(PathBuf, Option<Stamp>), String> {
    const LIMIT: u64 = 400 * 1024 * 1024;
    let executable = match kind {
        // 原生 EXE 已经写入同卷暂存目录，直接校验磁盘内容后移动。
        Kind::Executable => archive,
        Kind::Gzip | Kind::Zip => {
            let input = std::fs::File::open(archive).map_err(|_| "组件暂存文件丢失")?;
            let mut output = std::fs::File::create_new(&destination).map_err(|_| "无法解压组件")?;
            if matches!(kind, Kind::Gzip) {
                let mut decoder = flate2::read::GzDecoder::new(input).take(LIMIT);
                std::io::copy(&mut decoder, &mut output).map_err(|_| "组件解压失败")?;
            } else {
                let mut zip = zip::ZipArchive::new(input).map_err(|_| "组件归档损坏")?;
                let name = zip
                    .file_names()
                    .find(|name| name.ends_with("/bin/ffmpeg.exe"))
                    .ok_or("组件归档缺少FFmpeg")?
                    .to_owned();
                let mut entry = zip.by_name(&name).map_err(|_| "组件归档损坏")?.take(LIMIT);
                std::io::copy(&mut entry, &mut output).map_err(|_| "组件解压失败")?;
            }
            output.flush().map_err(|_| "组件保存失败")?;
            destination
        }
    };
    if digest(&executable).map_err(|_| "组件校验失败")? != expected {
        return Err("组件 EXE 校验失败".into());
    }
    let stamp = std::fs::metadata(&executable)
        .ok()
        .and_then(|m| Some((m.len(), m.modified().ok()?)));
    Ok((executable, stamp))
}

async fn request_asset(
    client: &reqwest::Client,
    url: &str,
    cancel: &CancellationToken,
    timeout: Duration,
) -> Result<reqwest::Response, String> {
    tokio::select! {
        _ = cancel.cancelled() => Err("下载已取消".into()),
        result = tokio::time::timeout(timeout, client.get(url).send()) => {
            result.map_err(|_| "下载组件响应超时")?
                .map_err(|_| "下载组件连接失败".into())
        }
    }
}
impl Runtime {
    pub fn new(root: &Path, client: reqwest::Client) -> Self {
        let (yt_name, yt_hash, qjs, qhash) = if cfg!(target_arch = "x86") {
            (
                "yt-dlp_x86.exe",
                "7ce38c77db13db50c64e656b1056a0448e6c38ec0f0ccf28e30dd5271c008850",
                "qjs-windows-x86.exe",
                "dedc4dd8da20234d206c433a706336fede47a14e75c690cb607f81aa9c9c71be",
            )
        } else if cfg!(target_arch = "aarch64") {
            (
                "yt-dlp_arm64.exe",
                "1380a9f105302764e6a5d383c2f07238ae242f0f4fbf3414aea00e56619a79b3",
                "qjs-windows-x86.exe",
                "dedc4dd8da20234d206c433a706336fede47a14e75c690cb607f81aa9c9c71be",
            )
        } else {
            (
                "yt-dlp.exe",
                "33121d192d706e62f684a06f80918e3f3a8ba52ac3a65213b6951c39c7d9f555",
                "qjs-windows-x86_64.exe",
                "2aeabf0092c3262d6b2609824418f7dd7ed1f1df939f73b2b15645230cac0d77",
            )
        };
        let mut assets = vec![
            asset(
                "yt-dlp.exe",
                format!("https://github.com/yt-dlp/yt-dlp/releases/download/{VERSION}/{yt_name}"),
                yt_hash,
                yt_hash,
                Kind::Executable,
                100 * 1024 * 1024,
            ),
            asset(
                "qjs.exe",
                format!("https://github.com/quickjs-ng/quickjs/releases/download/v0.17.0/{qjs}"),
                qhash,
                qhash,
                Kind::Executable,
                8 * 1024 * 1024,
            ),
        ];
        if cfg!(target_arch = "x86") {
            assets.push(asset(
                "ffmpeg.exe",
                "https://github.com/eugeneware/ffmpeg-static/releases/download/b4.4.1/win32-ia32.gz".into(),
                "6cbc74f5f1f4136bdbe2e6bb92e823ffb06ed786fdcbe899113789fd4c506403",
                "f8547659a857a58fc43fb06a5a315d85b609f3e9d900d2bf083edff2072c7fa2",
                Kind::Gzip,
                40 * 1024 * 1024,
            ));
        } else if cfg!(target_arch = "aarch64") {
            assets.push(asset(
                "ffmpeg.exe",
                "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-09-30-13-08/ffmpeg-n9.0.2-17-g2a571b6068-winarm64-gpl-9.0.zip".into(),
                "6dcd0626f9f6d6c7323565e57410e9f37ed14a85946ec9ea9caff294ca32f5c0",
                include_str!("../arm64-ffmpeg.sha256").trim(),
                Kind::Zip,
                180 * 1024 * 1024,
            ));
        } else {
            assets.push(asset(
                "ffmpeg.exe",
                "https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-win32-x64.gz".into(),
                "8883a3dffbd0a16cf4ef95206ea05283f78908dbfb118f73c83f4951dcc06d77",
                "04e1307997530f9cf2fe35cba2ca7e8875ca91da02f89d6c7243df819c94ad00",
                Kind::Gzip,
                40 * 1024 * 1024,
            ));
        }
        Self {
            root: root
                .join("download-tools/tauri-2026.11.01")
                .join(std::env::consts::ARCH),
            client,
            assets,
        }
    }
    async fn verified(&self, asset: &Asset) -> bool {
        let mut checked = asset.checked.lock().await;
        let path = self.path(asset.name);
        let stamp = tokio::fs::metadata(&path)
            .await
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| Some((m.len(), m.modified().ok()?)));
        let Some(stamp) = stamp else {
            *checked = None;
            return false;
        };
        if *checked == Some(stamp) {
            return true;
        }
        let hash = asset.raw;
        let ok = tokio::task::spawn_blocking(move || digest(&path).is_ok_and(|d| d == hash))
            .await
            .unwrap_or(false);
        *checked = ok.then_some(stamp);
        ok
    }
    pub fn path(&self, key: &str) -> PathBuf {
        self.root.join(key)
    }
    pub async fn status(&self) -> serde_json::Value {
        let installed =
            futures_util::future::join_all(self.assets.iter().map(|a| self.verified(a)))
                .await
                .into_iter()
                .all(|ok| ok);
        serde_json::json!({"supported":true,"installed":installed,"version":VERSION,"reason":"","architecture":std::env::consts::ARCH})
    }
    pub async fn ensure(
        &self,
        key: &str,
        cancel: &CancellationToken,
        progress: Progress,
    ) -> Result<PathBuf, String> {
        let a = self
            .assets
            .iter()
            .find(|a| a.name == key)
            .ok_or("未知下载组件")?;
        // 相同组件只下载一次，准备新组件时不阻塞其他已就绪的工具。
        let _guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("下载已取消".into()),
            guard = a.gate.lock() => guard,
        };
        let target = self.path(key);
        if self.verified(a).await {
            if cancel.is_cancelled() {
                return Err("下载已取消".into());
            }
            return Ok(target);
        }
        tokio::fs::create_dir_all(&self.root)
            .await
            .map_err(|_| "无法创建组件目录")?;
        let temp = tempfile::Builder::new()
            .prefix("component-")
            .tempdir_in(&self.root)
            .map_err(|_| "无法创建组件暂存目录")?;
        let archive = temp.path().join("download");
        progress(format!("正在准备{}", a.name), 0, 0);
        let response = request_asset(&self.client, &a.url, cancel, Duration::from_secs(25)).await?;
        if !response.status().is_success() {
            return Err(format!(
                "下载组件获取失败（{}）",
                response.status().as_u16()
            ));
        }
        let total = response.content_length().unwrap_or(0);
        if total > a.max {
            return Err("下载组件大小异常".into());
        }
        let mut stream = response.bytes_stream();
        let output = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&archive)
            .await
            .map_err(|_| "无法保存下载组件")?;
        let mut file = tokio::io::BufWriter::with_capacity(256 * 1024, output);
        let mut hash = Sha256::new();
        let mut received = 0;
        let mut last = std::time::Instant::now();
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err("下载已取消".into()),
                value = tokio::time::timeout(Duration::from_secs(25),stream.next()) =>
                    value.map_err(|_|"下载组件无数据超时")?,
            };
            let Some(chunk) = chunk else {
                break;
            };
            let chunk = chunk.map_err(|_| "下载组件传输失败")?;
            received += chunk.len() as u64;
            if received > a.max {
                return Err("下载组件大小异常".into());
            }
            hash.update(&chunk);
            file.write_all(&chunk)
                .await
                .map_err(|_| "组件保存失败，请检查磁盘空间")?;
            if last.elapsed() >= Duration::from_millis(100) {
                progress(format!("正在准备{}", a.name), received, total);
                last = std::time::Instant::now();
            }
        }
        file.flush().await.map_err(|_| "组件保存失败")?;
        drop(file);
        if hex::encode(hash.finalize()) != a.hash {
            return Err("下载组件 SHA256 校验失败".into());
        }
        if cancel.is_cancelled() {
            return Err("下载已取消".into());
        }
        let extracted = temp.path().join("verified.exe");
        let kind = a.kind;
        let expected = a.raw;
        let (executable, stamp) = tokio::task::spawn_blocking(move || {
            extract_and_verify(archive, extracted, kind, expected)
        })
        .await
        .map_err(|_| "组件解压失败")??;
        if cancel.is_cancelled() {
            return Err("下载已取消".into());
        }
        tokio::fs::rename(executable, &target)
            .await
            .map_err(|_| "无法更新下载组件")?;
        *a.checked.lock().await = stamp;
        temp.close().map_err(|_| "组件已保存，但暂存清理失败")?;
        Ok(target)
    }
    pub async fn ensure_all(
        &self,
        cancel: &CancellationToken,
        progress: Progress,
    ) -> Result<(), String> {
        for key in ["yt-dlp.exe", "qjs.exe", "ffmpeg.exe"] {
            self.ensure(key, cancel, progress.clone()).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::TcpListener, sync::oneshot, task::JoinHandle};

    async fn server(respond: bool) -> (String, oneshot::Receiver<()>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (ready, received) = oneshot::channel();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let _ = socket.read(&mut request).await.unwrap();
            let _ = ready.send(());
            if respond {
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\ncomplete").await.unwrap();
            } else {
                std::future::pending::<()>().await;
            }
        });
        (format!("http://{address}/component"), received, task)
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn verified_components_are_rechecked_when_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut runtime = Runtime::new(dir.path(), client());
        runtime.root = dir.path().to_owned();
        let hash: &'static str = Box::leak(digest_bytes(b"complete").into_boxed_str());
        let asset = asset("tool.exe", String::new(), hash, hash, Kind::Executable, 1);
        assert!(!runtime.verified(&asset).await);
        std::fs::write(dir.path().join("tool.exe"), b"complete").unwrap();
        assert!(runtime.verified(&asset).await);
        assert!(asset.checked.lock().await.is_some());
        std::fs::write(dir.path().join("tool.exe"), b"tampered!").unwrap();
        assert!(!runtime.verified(&asset).await);
        assert!(asset.checked.lock().await.is_none());
    }
    fn digest_bytes(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }
    #[tokio::test]
    async fn component_response_timeout_covers_connected_server_without_headers() {
        let (url, received, server) = server(false).await;
        let result = request_asset(
            &client(),
            &url,
            &CancellationToken::new(),
            Duration::from_millis(200),
        )
        .await;
        assert_eq!(result.unwrap_err(), "下载组件响应超时");
        received.await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn component_request_can_cancel_while_waiting_for_headers() {
        let (url, received, server) = server(false).await;
        let token = CancellationToken::new();
        let pending = {
            let token = token.clone();
            tokio::spawn(async move {
                request_asset(&client(), &url, &token, Duration::from_secs(30)).await
            })
        };
        received.await.unwrap();
        token.cancel();
        let result = tokio::time::timeout(Duration::from_secs(2), pending)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.unwrap_err(), "下载已取消");
        server.abort();
    }

    #[tokio::test]
    async fn component_request_returns_successful_response() {
        let (url, _, server) = server(true).await;
        let response = request_asset(
            &client(),
            &url,
            &CancellationToken::new(),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert!(response.status().is_success());
        assert_eq!(response.bytes().await.unwrap().as_ref(), b"complete");
        server.await.unwrap();
    }

    fn quiet() -> Progress {
        std::sync::Arc::new(|_, _, _| {})
    }

    #[tokio::test]
    async fn a_slow_component_does_not_block_a_different_tool() {
        let dir = tempfile::tempdir().unwrap();
        let (url, ready, server) = server(false).await;
        let hash = Box::leak(digest_bytes(b"complete").into_boxed_str());
        let mut runtime = Runtime::new(dir.path(), client());
        runtime.root = dir.path().to_owned();
        runtime.assets = vec![
            asset("slow", url, hash, hash, Kind::Executable, 20),
            asset("ready", String::new(), hash, hash, Kind::Executable, 20),
        ];
        std::fs::write(runtime.path("ready"), b"complete").unwrap();
        let cancel = CancellationToken::new();
        let slow = runtime.ensure("slow", &cancel, quiet());
        tokio::pin!(slow);
        tokio::select! {
            r = &mut slow => panic!("unexpected result {r:?}"),
            r = ready => r.unwrap(),
        }
        let ready = tokio::time::timeout(
            Duration::from_secs(2),
            runtime.ensure("ready", &cancel, quiet()),
        )
        .await
        .unwrap();
        assert_eq!(ready.unwrap(), runtime.path("ready"));
        cancel.cancel();
        assert_eq!(slow.await.unwrap_err(), "下载已取消");
        assert_eq!(
            runtime.ensure("ready", &cancel, quiet()).await.unwrap_err(),
            "下载已取消"
        );
        server.abort();
    }

    #[tokio::test]
    async fn concurrent_requests_install_once_and_reuse_the_verified_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _ready, server) = server(true).await;
        let hash = Box::leak(digest_bytes(b"complete").into_boxed_str());
        let mut runtime = Runtime::new(dir.path(), client());
        runtime.assets = vec![asset("tool.exe", url, hash, hash, Kind::Executable, 20)];
        let cancel = CancellationToken::new();
        let (a, b) = tokio::join!(
            runtime.ensure("tool.exe", &cancel, quiet()),
            runtime.ensure("tool.exe", &cancel, quiet())
        );
        assert_eq!(a.unwrap(), b.unwrap());
        assert!(runtime.assets[0].checked.lock().await.is_some());
        assert_eq!(
            std::fs::read(runtime.path("tool.exe")).unwrap(),
            b"complete"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn status_reuses_verification_while_an_installer_holds_the_gate() {
        let dir = tempfile::tempdir().unwrap();
        let hash = Box::leak(digest_bytes(b"complete").into_boxed_str());
        let mut runtime = Runtime::new(dir.path(), client());
        runtime.root = dir.path().into();
        runtime.assets = vec![asset(
            "tool.exe",
            String::new(),
            hash,
            hash,
            Kind::Executable,
            20,
        )];
        let _gate = runtime.assets[0].gate.lock().await;
        let status = || tokio::time::timeout(Duration::from_secs(2), runtime.status());
        assert_eq!(status().await.unwrap()["installed"], false);
        std::fs::write(runtime.path("tool.exe"), b"complete").unwrap();
        let (first, second) = tokio::join!(status(), status());
        assert_eq!(first.unwrap()["installed"], true);
        assert_eq!(second.unwrap()["installed"], true);
        std::fs::write(runtime.path("tool.exe"), b"broken").unwrap();
        assert_eq!(status().await.unwrap()["installed"], false);
    }

    #[tokio::test]
    async fn hash_mismatch_never_overwrites_the_previous_component() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _ready, server) = server(true).await;
        let mut runtime = Runtime::new(dir.path(), client());
        runtime.root = dir.path().into();
        runtime.assets = vec![asset("tool.exe", url, "bad", "bad", Kind::Executable, 20)];
        std::fs::write(runtime.path("tool.exe"), b"previous").unwrap();
        let result = runtime
            .ensure("tool.exe", &CancellationToken::new(), quiet())
            .await;
        assert!(result.unwrap_err().contains("SHA256"));
        assert_eq!(
            std::fs::read(runtime.path("tool.exe")).unwrap(),
            b"previous"
        );
        server.await.unwrap();
    }
}
