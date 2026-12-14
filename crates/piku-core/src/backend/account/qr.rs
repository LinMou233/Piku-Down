use super::{text, Backend, BiliSession, NavState};
use crate::backend::bilibili::api_data;
use base64::Engine;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use url::Url;

const GENERATE: &str = "https://passport.bilibili.com/x/passport-login/web/qrcode/generate";
const POLL: &str = "https://passport.bilibili.com/x/passport-login/web/qrcode/poll";

#[derive(Clone)]
pub(in crate::backend) struct QrLogin {
    key: Option<String>,
    session: BiliSession,
    cancel: CancellationToken,
}

impl Backend {
    pub fn cancel_login(&self) {
        if let Some(active) = self.qr_login.lock().take() {
            active.cancel.cancel();
        }
    }

    fn begin_login(&self) -> Result<QrLogin, String> {
        let login = QrLogin {
            key: None,
            session: BiliSession::new().map_err(|_| "无法初始化登录")?,
            cancel: self.lifetime.child_token(),
        };
        if let Some(previous) = self.qr_login.lock().replace(login.clone()) {
            previous.cancel.cancel();
        }
        Ok(login)
    }

    pub(in crate::backend) async fn generate_qr(&self) -> Result<Value, String> {
        let login = self.begin_login()?;
        let data = api_data(login.session.api_body(GENERATE, &login.cancel).await?)?;
        let key = text(&data, "qrcode_key");
        let url = text(&data, "url");
        if key.is_empty() || url.is_empty() {
            return Err("二维码生成失败".into());
        }
        let svg = qrcode::QrCode::new(url)
            .map_err(|_| "二维码生成失败")?
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(256, 256)
            .build();
        let mut active = self.qr_login.lock();
        let current = active
            .as_mut()
            .filter(|_| !login.cancel.is_cancelled())
            .ok_or("二维码已过期")?;
        current.key = Some(key.to_owned());
        let image = base64::engine::general_purpose::STANDARD.encode(svg);
        Ok(json!({"key":key, "image":format!("data:image/svg+xml;base64,{image}")}))
    }

    pub(in crate::backend) async fn poll_qr(self: &Arc<Self>, key: &str) -> Result<Value, String> {
        let _guard = self.polling.lock().await;
        let login = self
            .qr_login
            .lock()
            .as_ref()
            .filter(|login| login.key.as_deref() == Some(key))
            .cloned();
        let Some(login) = login else {
            return Ok(json!({"code":86038}));
        };
        let mut url = Url::parse(POLL).unwrap();
        url.query_pairs_mut().append_pair("qrcode_key", key);
        let data = api_data(login.session.api_body(url.as_str(), &login.cancel).await?)?;
        if data["code"] != 0 {
            return Ok(data);
        }

        let mut state = login.session.nav_state(&login.cancel).await;
        for _ in 0..2 {
            if !matches!(state, NavState::Unknown(_)) {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(1500)) => (),
                _ = login.cancel.cancelled() => return Ok(json!({"code":86038})),
            }
            state = login.session.nav_state(&login.cancel).await;
        }
        let Some(profile) = self.finish_login(login, state)? else {
            return Ok(json!({"code":86038}));
        };
        let retry = profile.get("error").is_some();
        self.emit("authStateChanged", profile);
        if retry {
            self.clone().recheck_account_later();
        }
        let _ = self.host.close_login();
        Ok(data)
    }

    fn finish_login(&self, login: QrLogin, state: NavState) -> Result<Option<Value>, String> {
        let _changes = self.account_changes.lock();
        let mut active = self.qr_login.lock();
        if login.cancel.is_cancelled() || active.is_none() {
            return Ok(None);
        }
        let profile = match state {
            NavState::LoggedIn(profile) => profile,
            NavState::LoggedOut => return Err("登录尚未验证，请稍后重试".into()),
            NavState::Unknown(error) => json!({"logged":false, "error":error}),
        };
        let cookies = login
            .session
            .credentials()
            .ok_or("登录尚未验证，请稍后重试")?;
        self.secret_write("bili-session.bin", cookies.as_bytes())?;
        self.switch_session(login.session, profile.clone());
        *active = None;
        login.cancel.cancel();
        Ok(Some(profile))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::HeadlessHost;

    fn setup() -> (tempfile::TempDir, Arc<Backend>) {
        let dir = tempfile::tempdir().unwrap();
        let core = Backend::new(dir.path().into(), Arc::new(HeadlessHost)).unwrap();
        (dir, Arc::new(core))
    }

    fn set_fake_session(login: &QrLogin) {
        login.session.jar.add_cookie_str(
            "SESSDATA=test-only; Domain=.bilibili.com; Path=/; Secure",
            &super::super::API_ORIGIN,
        );
    }

    #[test]
    fn refreshed_or_closed_qr_cannot_install_a_late_session() {
        let (dir, b) = setup();
        let first = b.begin_login().unwrap();
        let current = b.begin_login().unwrap();
        set_fake_session(&first);
        assert!(first.cancel.is_cancelled());
        assert!(!current.cancel.is_cancelled());
        let success = || NavState::LoggedIn(json!({"logged":true, "mid":123}));
        assert!(b.finish_login(first, success()).unwrap().is_none());
        assert!(!b.has_bili_session());
        b.cancel_login();
        set_fake_session(&current);
        assert!(b.finish_login(current, success()).unwrap().is_none());
        assert!(!b.has_bili_session());
        assert!(!dir.path().join("bili-session.bin").exists());
    }

    #[cfg(windows)]
    #[test]
    fn successful_scan_switches_once_and_logout_detaches_old_requests() {
        let (dir, b) = setup();
        let login = b.begin_login().unwrap();
        set_fake_session(&login);
        assert!(!b.has_bili_session());
        let profile = json!({"logged":true, "mid":1});
        assert_eq!(
            b.finish_login(login.clone(), NavState::LoggedIn(profile.clone()))
                .unwrap(),
            Some(profile)
        );
        assert!(b.has_bili_session());
        assert!(BiliSession::restore(dir.path())
            .unwrap()
            .credentials()
            .is_some());
        assert!(b
            .finish_login(login.clone(), NavState::LoggedOut)
            .unwrap()
            .is_none());
        b.logout().unwrap();
        set_fake_session(&login);
        assert!(!b.has_bili_session());
        assert!(!dir.path().join("bili-session.bin").exists());
    }

    #[tokio::test]
    async fn stale_poll_expires_without_network() {
        let (_dir, b) = setup();
        let _pending = b.begin_login().unwrap();
        assert_eq!(b.poll_qr("old").await.unwrap()["code"], 86038);
        assert_eq!(b.poll_qr("").await.unwrap()["code"], 86038);
    }
}
