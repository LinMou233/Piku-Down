mod account;
mod bilibili;
mod credentials;
mod library;
mod preferences;

use crate::host::{DesktopHost, WindowRole};
use crate::{media::ExternalRecord, process::Progress, queue::Queue, runtime::Runtime, security};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub use preferences::sanitize_settings;
pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub struct CookieRecord {
    pub text: String,
    pub persistent: bool,
}
pub struct Backend {
    _profile_lock: std::fs::File,
    pub root: PathBuf,
    pub host: Arc<dyn DesktopHost>,
    pub client: reqwest::Client,
    session: Mutex<account::BiliSession>,
    /// 只用于展开b23.tv短链接：只在b23.tv内部跟随重定向，不带登录Cookie。
    pub short_links: reqwest::Client,
    pub runtime: Runtime,
    pub store: Mutex<()>,
    pub cookies: Mutex<HashMap<String, CookieRecord>>,
    pub profile: Mutex<Value>,
    qr_login: Mutex<Option<account::QrLogin>>,
    pub parsed: Mutex<HashMap<String, ExternalRecord>>,
    pub play_cache: Mutex<bilibili::PlayCache>,
    pub auth_epoch: AtomicU64,
    pub(crate) account_changes: Mutex<()>,
    external_epochs: [AtomicU64; 2],
    polling: tokio::sync::Mutex<()>,
    pub queue: Mutex<Queue>,
    pub closing: AtomicBool,
    shutdown_guard: tokio::sync::Mutex<()>,
    pub lifetime: CancellationToken,
}
impl Backend {
    pub fn new(
        root: PathBuf,
        host: Arc<dyn DesktopHost>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        std::fs::create_dir_all(&root)?;
        let profile_lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("profile.lock"))?;
        profile_lock
            .try_lock()
            .map_err(|_| "配置目录正在被其他实例使用")?;
        let session = account::BiliSession::restore(&root)?;
        let client = reqwest::Client::builder()
            .user_agent(concat!("Mozilla/5.0 Piku-Down/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()?;
        let short_links = reqwest::Client::builder()
            .user_agent("Mozilla/5.0")
            .connect_timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 10 {
                    attempt.error("短链接重定向次数过多")
                } else if crate::links::short_link_follow(attempt.url()) {
                    attempt.follow()
                } else {
                    // 跳出b23.tv时停下，由调用方读取Location判断是否为B站视频，不请求目标页面。
                    attempt.stop()
                }
            }))
            .build()?;
        let private = root.join("private-temp");
        if private.exists() {
            std::fs::remove_dir_all(&private)?;
        }
        std::fs::create_dir_all(&private)?;
        let runtime = Runtime::new(&root, client.clone());
        let backend = Self {
            _profile_lock: profile_lock,
            root,
            host,
            client,
            session: Mutex::new(session),
            short_links,
            runtime,
            store: Mutex::new(()),
            cookies: Mutex::new(HashMap::new()),
            profile: Mutex::new(json!({"logged":false})),
            qr_login: Mutex::new(None),
            parsed: Mutex::new(HashMap::new()),
            play_cache: Mutex::new(HashMap::new()),
            auth_epoch: AtomicU64::new(0),
            account_changes: Mutex::new(()),
            external_epochs: [AtomicU64::new(0), AtomicU64::new(0)],
            polling: tokio::sync::Mutex::new(()),
            queue: Mutex::new(Queue::default()),
            closing: AtomicBool::new(false),
            shutdown_guard: tokio::sync::Mutex::new(()),
            lifetime: CancellationToken::new(),
        };
        backend.migrate_preferences();
        Ok(backend)
    }
    pub fn emit(&self, name: &str, value: Value) {
        self.host.emit(name, value);
    }
    pub fn component_progress(self: &Arc<Self>) -> Progress {
        let this = self.clone();
        Arc::new(move |label, received, total| {
            this.emit(
                "progress",
                json!({"label":label,"received":received,"total":total}),
            )
        })
    }
    async fn choose(
        &self,
        folder: bool,
        title: &str,
        extensions: &[&str],
    ) -> Result<Option<PathBuf>, String> {
        self.host.pick_path(folder, title, extensions).await
    }
    /// 追加一行诊断日志（配置目录下的piku.log，超过1MB时轮换一次）。不记录Cookie或请求参数。
    pub fn log(&self, line: &str) {
        let path = self.root.join("piku.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1024 * 1024) {
            let _ = std::fs::rename(&path, self.root.join("piku.log.1"));
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let line: String = line.chars().filter(|c| *c != '\r' && *c != '\n').collect();
            let _ = writeln!(file, "{} {}", now(), line);
        }
    }
    pub async fn dispatch(
        self: Arc<Self>,
        role: WindowRole,
        command: &str,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        let result = self.clone().dispatch_inner(role, command, args).await;
        if let Err(error) = &result {
            if command != "poll" && error != "下载已取消" {
                self.log(&format!("[{command}] {error}"));
            }
        }
        result
    }
    async fn dispatch_inner(
        self: Arc<Self>,
        role: WindowRole,
        command: &str,
        args: Vec<Value>,
    ) -> Result<Value, String> {
        let mut args = args.into_iter();
        let first = args.next().unwrap_or_default();
        let second = args.next().unwrap_or_default();
        if role == WindowRole::Login
            && !matches!(command, "qr" | "poll" | "loginClose")
            && !(command == "windowAction" && first == "drag")
        {
            return Err("无效的窗口请求".into());
        }
        if role == WindowRole::Main && matches!(command, "qr" | "poll" | "loginClose") {
            return Err("请在登录窗口操作".into());
        }
        match command {
            "settings" => Ok(self.settings()),
            "saveSettings" => self.update_settings(&first, None),
            "folder" => {
                let Some(folder) = self.choose(true, "选择下载目录", &[]).await? else {
                    return Ok(Value::Null);
                };
                self.update_settings(&Value::Null, Some(&folder))?;
                Ok(json!(folder))
            }
            "newTaskId" => Ok(json!(uuid::Uuid::new_v4().to_string())),
            "history" => Ok(self.read("history", json!([]))),
            "clearHistory" => {
                self.write("history", &json!([]))?;
                Ok(json!([]))
            }
            "account" => Ok(self.account().await),
            "authState" => Ok(self.profile.lock().clone()),
            "logout" => self.logout(),
            "openLogin" => {
                let profile = self.account().await;
                if profile["logged"] != true {
                    self.host.open_login()?;
                }
                Ok(profile)
            }
            "qr" => self.generate_qr().await,
            "poll" => self.poll_qr(first.as_str().unwrap_or_default()).await,
            "loginClose" => {
                self.cancel_login();
                self.host.close_login()?;
                Ok(Value::Null)
            }
            "parse" => {
                self.parse_input(
                    first.as_str().unwrap_or_default(),
                    text(&second, "access"),
                    &self.lifetime,
                    self.component_progress(),
                )
                .await
            }
            "formats" => {
                self.formats(first.as_str().unwrap_or_default(), &second, &self.lifetime)
                    .await
            }
            "download" => self.single(first).await,
            "cancel" | "cancelAndDelete" => self.cancel(first.as_str()).await,
            "batchState" => Ok(self.snapshot()),
            "batchAdd" => self.add_batch(first.as_str().unwrap_or_default(), second),
            "batchStart" | "batchResume" => {
                self.set_paused(false);
                self.pump();
                Ok(self.snapshot())
            }
            "batchPause" => {
                self.set_paused(true);
                Ok(self.snapshot())
            }
            "batchConcurrency" => {
                let n = first.as_u64().ok_or("无效并发数")?;
                if !(1..=3).contains(&n) {
                    return Err("同时下载数量必须为1～3".into());
                }
                {
                    let mut q = self.queue.lock();
                    q.concurrency = n as usize;
                    q.revision += 1;
                }
                self.pump();
                Ok(self.snapshot())
            }
            "batchCancelAll" => {
                self.set_paused(true);
                self.cancel_all(true).await?;
                Ok(self.snapshot())
            }
            "batchClear" => self.clear_queue(),
            "externalState" => Ok(
                json!({"accounts":self.external_accounts(),"runtime":self.runtime.status().await}),
            ),
            "externalInstall" => {
                self.idle_accounts()?;
                self.runtime
                    .ensure_all(&self.lifetime, self.component_progress())
                    .await?;
                Ok(self.runtime.status().await)
            }
            "externalImport" => {
                self.idle_accounts()?;
                let platform = first.as_str().unwrap_or_default();
                if !["x", "youtube"].contains(&platform) {
                    return Err("不支持的平台".into());
                }
                let Some(file) = self.choose(false, "导入Cookie", &["txt"]).await? else {
                    return Ok(Value::Null);
                };
                if tokio::fs::metadata(&file)
                    .await
                    .map_err(|_| "无法读取Cookie文件")?
                    .len()
                    > 2 * 1024 * 1024
                {
                    return Err("Cookie文件过大".into());
                }
                let plain = tokio::fs::read_to_string(file)
                    .await
                    .map_err(|_| "Cookie文件必须为UTF-8文本")?;
                let text = security::normalize_cookies(&plain, platform, now() / 1000)?;
                let remember = second["remember"] == true;
                self.save_cookie(platform, text, remember)?;
                Ok(self.external_accounts())
            }
            "externalRemember" => {
                self.remember_cookie(first.as_str().unwrap_or_default(), second == true)?;
                Ok(self.external_accounts())
            }
            "externalClear" => {
                self.clear_cookie(first.as_str().unwrap_or_default())?;
                Ok(self.external_accounts())
            }
            "wallpaper" => Ok(self.wallpaper()),
            "importWallpaper" => self.import_wallpaper().await,
            "reveal" => {
                let file = first.as_str().unwrap_or_default().to_owned();
                if !Path::new(&file).is_absolute() || !Path::new(&file).is_file() {
                    return Err("文件不存在".into());
                }
                tokio::task::spawn_blocking(move || crate::shell::reveal(Path::new(&file)))
                    .await
                    .map_err(|_| "打开文件位置失败")??;
                Ok(Value::Null)
            }
            "library" => self.library(first).await,
            "windowState" => self.host.window_state(role),
            "windowAction" => {
                let action = first.as_str().unwrap_or_default();
                if action == "close" {
                    self.shutdown().await;
                }
                self.host.window_action(role, action)
            }
            _ => Err("不支持的操作".into()),
        }
    }
    pub async fn shutdown(self: &Arc<Self>) {
        // 后续关闭请求必须等待正在进行的任务清理。
        let _guard = self.shutdown_guard.lock().await;
        if self.closing.swap(true, Ordering::SeqCst) {
            return;
        }
        self.lifetime.cancel();
        self.cancel_login();
        {
            self.queue.lock().closing = true;
        }
        let _ = self.cancel_all(false).await;
        self.cookies.lock().clear();
        let _ = self.host.close_login();
    }
}

#[cfg(test)]
mod tests;
