mod qr;
use super::{text, Backend};
use crate::security;
pub(super) use qr::QrLogin;
use reqwest::cookie::{CookieStore, Jar};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{atomic::Ordering, Arc, LazyLock},
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use url::Url;

pub(super) fn nav_conclusion(body: &Value) -> NavState {
    let data = &body["data"];
    match body["code"].as_i64() {
        Some(0) if data["isLogin"] == true => NavState::LoggedIn(json!({
            "logged":true, "name":data["uname"], "face":data["face"], "mid":data["mid"],
            "level":data["level_info"]["current_level"], "vip":data["vipStatus"]==1,
            "vipLabel":data["vip_label"]["text"].as_str().unwrap_or("大会员"),
            "vipDue":data["vipDueDate"]
        })),
        Some(0) if data["isLogin"] == false => NavState::LoggedOut,
        Some(-101) => NavState::LoggedOut,
        _ => NavState::Unknown(format!(
            "B站返回{}：{}",
            body["code"],
            text(body, "message")
        )),
    }
}
/// nav接口的结论。只有-101或isLogin=false才算确认未登录；网络错误、412风控等都是无法确认。
pub(super) enum NavState {
    LoggedIn(Value),
    LoggedOut,
    Unknown(String),
}

static API_ORIGIN: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://api.bilibili.com/").unwrap());

#[derive(Clone)]
pub(super) struct BiliSession {
    pub(super) client: reqwest::Client,
    jar: Arc<Jar>,
}

impl BiliSession {
    fn new() -> Result<Self, reqwest::Error> {
        let jar = Arc::new(Jar::default());
        let client = reqwest::Client::builder()
            .user_agent("Mozilla/5.0")
            .cookie_provider(jar.clone())
            .connect_timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()?;
        Ok(Self { client, jar })
    }

    pub(super) fn restore(root: &Path) -> Result<Self, reqwest::Error> {
        let session = Self::new()?;
        let saved = std::fs::read(root.join("bili-session.bin"))
            .ok()
            .and_then(|bytes| security::unseal(&bytes).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok());
        if let Some(saved) = saved {
            for pair in saved.split(';').map(str::trim) {
                if pair.contains('=') && !pair.contains(['\r', '\n']) {
                    session.jar.add_cookie_str(
                        &format!("{pair}; Domain=.bilibili.com; Path=/; Secure"),
                        &API_ORIGIN,
                    );
                }
            }
        }
        Ok(session)
    }

    fn credentials(&self) -> Option<reqwest::header::HeaderValue> {
        self.jar.cookies(&API_ORIGIN).filter(|value| {
            value.to_str().is_ok_and(|cookies| {
                cookies.split(';').any(|pair| {
                    pair.trim()
                        .strip_prefix("SESSDATA=")
                        .is_some_and(|s| !s.is_empty())
                })
            })
        })
    }

    async fn nav_state(&self, cancel: &CancellationToken) -> NavState {
        if self.credentials().is_none() {
            return NavState::LoggedOut;
        }
        match self
            .api_body("https://api.bilibili.com/x/web-interface/nav", cancel)
            .await
        {
            Ok(body) => nav_conclusion(&body),
            Err(error) => NavState::Unknown(error),
        }
    }
}

impl Backend {
    pub(crate) fn bili_client(&self) -> reqwest::Client {
        self.session.lock().client.clone()
    }

    pub fn has_bili_session(&self) -> bool {
        self.session.lock().credentials().is_some()
    }

    pub async fn account(&self) -> Value {
        let value = self.check_account().await;
        self.emit("authStateChanged", value.clone());
        value
    }
    /// 检查并更新登录状态，但不通知界面；由调用方决定何时发出authStateChanged。
    async fn check_account(&self) -> Value {
        let epoch = self.auth_epoch.load(Ordering::SeqCst);
        let session = self.session.lock().clone();
        let state = session.nav_state(&self.lifetime).await;
        self.commit_profile(epoch, state)
    }

    // 退出或换号之后才返回的旧请求不能覆盖当前账号。
    pub(super) fn commit_profile(&self, epoch: u64, state: NavState) -> Value {
        let mut current = self.profile.lock();
        if epoch != self.auth_epoch.load(Ordering::SeqCst) {
            return current.clone();
        }
        let next = match state {
            NavState::LoggedIn(profile) => profile,
            NavState::LoggedOut => json!({"logged":false}),
            NavState::Unknown(error) => {
                let mut previous = current.clone();
                previous["error"] = json!(error);
                return previous;
            }
        };
        if current["mid"] != next["mid"] || current["logged"] != next["logged"] {
            self.invalidate_play();
        }
        *current = next.clone();
        next
    }

    pub(super) fn expire_account(&self, epoch: u64) -> bool {
        let mut current = self.profile.lock();
        if current["logged"] != true || epoch != self.auth_epoch.load(Ordering::SeqCst) {
            return false;
        }
        self.invalidate_play();
        *current = json!({"logged":false});
        true
    }

    /// 扫码登录后仍无法确认账号时，在后台每隔10秒重新检查（最多5次），确认后界面自动更新。
    fn recheck_account_later(self: Arc<Self>) {
        tokio::spawn(async move {
            for _ in 0..5 {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(10)) => (),
                    _ = self.lifetime.cancelled() => return,
                }
                if self.account().await.get("error").is_none() {
                    return;
                }
            }
        });
    }
    // 切换整个会话，旧请求收到的 Set-Cookie 只会留在旧客户端。
    fn switch_session(&self, session: BiliSession, profile: Value) {
        let mut current = self.profile.lock();
        let mut active = self.session.lock();
        self.invalidate_play();
        *active = session;
        *current = profile;
    }

    pub(super) fn logout(&self) -> Result<Value, String> {
        let changes = self.account_changes.lock();
        if self.queue.lock().has_started_platform_work("bilibili") {
            return Err("请先完成或取消 B站下载".into());
        }
        let guest = BiliSession::new().map_err(|_| "无法切换账号")?;
        self.remove_secret("bili-session.bin")?;
        self.cancel_login();
        self.switch_session(guest, json!({"logged":false}));
        drop(changes);
        self.emit("authStateChanged", json!({"logged":false}));
        Ok(json!(true))
    }
}
