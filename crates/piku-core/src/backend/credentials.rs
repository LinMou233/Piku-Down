use super::{now, Backend, CookieRecord};
use crate::security;
use serde_json::{json, Value};
use std::{io::Write, sync::atomic::Ordering};

impl Backend {
    pub fn idle_accounts(&self) -> Result<(), String> {
        if self.queue.lock().has_work() {
            Err("请在下载结束后更改登录状态".into())
        } else {
            Ok(())
        }
    }
    pub(super) fn secret_write(&self, key: &str, bytes: &[u8]) -> Result<(), String> {
        let encrypted = security::seal(bytes).map_err(|_| "系统加密服务不可用，无法保存凭证")?;
        let mut file = tempfile::NamedTempFile::new_in(&self.root).map_err(|_| "无法保存凭证")?;
        file.write_all(&encrypted).map_err(|_| "无法保存凭证")?;
        file.persist(self.root.join(key))
            .map_err(|_| "无法保存凭证")?;
        Ok(())
    }
    pub fn cookie(&self, platform: &str) -> Result<Option<String>, String> {
        if !["x", "youtube"].contains(&platform) {
            return Err("不支持的平台".into());
        }
        let mut sessions = self.cookies.lock();
        if !sessions.contains_key(platform) {
            match std::fs::read(self.root.join(format!("external-{platform}.bin"))) {
                Ok(bytes) => {
                    let plain = security::unseal(&bytes)
                        .map_err(|_| "保存的Cookie无法读取，请清除后重新导入")?;
                    let plain = String::from_utf8(plain).map_err(|_| "保存的Cookie无效")?;
                    let text = security::normalize_cookies(&plain, platform, now() / 1000)?;
                    sessions.insert(
                        platform.into(),
                        CookieRecord {
                            text,
                            persistent: true,
                        },
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => return Err("无法读取保存的Cookie".into()),
            }
        }
        sessions
            .get(platform)
            .map(|r| security::normalize_cookies(&r.text, platform, now() / 1000))
            .transpose()
    }
    pub(super) fn external_accounts(&self) -> Value {
        let mut value = json!({});
        for p in ["x", "youtube"] {
            match self.cookie(p) {
                Ok(cookie) => {
                    let persistent = self.cookies.lock().get(p).is_some_and(|r| r.persistent);
                    value[p] = json!({"saved":cookie.is_some(),"persistent":persistent});
                }
                Err(_) => {
                    value[p] = json!({"saved":false,"persistent":self.root.join(format!("external-{p}.bin")).exists(),"error":"Cookie无法读取或已过期，请清除后重新导入"})
                }
            }
        }
        value
    }
    pub fn cookie_file(
        &self,
        platform: &str,
        access: &str,
    ) -> Result<Option<tempfile::NamedTempFile>, String> {
        if access == "public" {
            return Ok(None);
        }
        if access != "session" {
            return Err("无效的访问方式".into());
        }
        let text = self
            .cookie(platform)?
            .ok_or("请先在设置中导入该平台的Cookie")?;
        let mut file = tempfile::Builder::new()
            .prefix("cookie-")
            .suffix(".txt")
            .tempfile_in(self.root.join("private-temp"))
            .map_err(|_| "无法创建本地Cookie暂存文件")?;
        file.write_all(text.as_bytes())
            .map_err(|_| "无法写入本地Cookie暂存文件")?;
        file.flush().map_err(|_| "无法刷新Cookie暂存文件")?;
        Ok(Some(file))
    }
    pub(super) fn remove_secret(&self, key: &str) -> Result<(), String> {
        match std::fs::remove_file(self.root.join(key)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("本地凭证删除失败，请检查文件是否被占用".into()),
        }
    }
    fn write_cookie(&self, platform: &str, text: &str, persistent: bool) -> Result<(), String> {
        if !["x", "youtube"].contains(&platform) {
            return Err("不支持的平台".into());
        }
        let key = format!("external-{platform}.bin");
        if persistent {
            self.secret_write(&key, text.as_bytes())
        } else {
            self.remove_secret(&key)
        }
    }

    pub(super) fn remember_cookie(&self, platform: &str, persistent: bool) -> Result<(), String> {
        let _changes = self.account_changes.lock();
        self.idle_accounts()?;
        let text = self.cookie(platform)?.ok_or("请先导入Cookie")?;
        self.write_cookie(platform, &text, persistent)?;
        // 仅更改保存方式，已解析的下载选项仍有效。
        if let Some(record) = self.cookies.lock().get_mut(platform) {
            record.persistent = persistent;
        }
        Ok(())
    }

    pub(super) fn save_cookie(
        &self,
        platform: &str,
        text: String,
        persistent: bool,
    ) -> Result<(), String> {
        let _changes = self.account_changes.lock();
        self.idle_accounts()?;
        self.write_cookie(platform, &text, persistent)?;
        self.cookies
            .lock()
            .insert(platform.into(), CookieRecord { text, persistent });
        self.invalidate_external(platform);
        Ok(())
    }

    pub(crate) fn external_version(&self, platform: &str) -> u64 {
        self.external_epochs[usize::from(platform == "youtube")].load(Ordering::SeqCst)
    }

    pub(super) fn invalidate_external(&self, platform: &str) {
        let mut parsed = self.parsed.lock();
        self.external_epochs[usize::from(platform == "youtube")].fetch_add(1, Ordering::SeqCst);
        parsed.retain(|_, record| record.source.platform != platform || record.access == "public");
    }

    pub(crate) fn clear_cookie(&self, platform: &str) -> Result<(), String> {
        let _changes = self.account_changes.lock();
        self.idle_accounts()?;
        self.write_cookie(platform, "", false)?;
        self.cookies.lock().remove(platform);
        self.invalidate_external(platform);
        Ok(())
    }
}
