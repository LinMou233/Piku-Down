use super::{text, Backend};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const HISTORY_LIMIT: usize = 300;

fn color_or(value: &Value, fallback: &str) -> String {
    value
        .as_str()
        .filter(|s| {
            s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
        })
        .unwrap_or(fallback)
        .to_ascii_lowercase()
}
/// 只保留已知设置项并校正类型与范围，旧版迁移或界面传入的异常值不会写回磁盘。
pub fn sanitize_settings(settings: &mut Value, default_dir: &Path) {
    let source = settings.take();
    let download_dir = source["downloadDir"]
        .as_str()
        .filter(|s| Path::new(s).is_absolute())
        .map(|s| json!(s))
        .unwrap_or_else(|| json!(default_dir));
    *settings = json!({
        "dragEffects": true,
        "performance": source["performance"].as_bool().unwrap_or(false),
        "mode": if source["mode"] == "wallpaper" { "wallpaper" } else { "color" },
        "color": color_or(&source["color"], "#e7ebf2"),
        "darkColor": color_or(&source["darkColor"], "#171a24"),
        "blur": source["blur"].as_f64().filter(|n| n.is_finite()).unwrap_or(12.0).clamp(0.0, 40.0),
        "collapsed": source["collapsed"].as_bool().unwrap_or(false),
        "theme": if source["theme"] == "dark" { "dark" } else { "light" },
        "downloadDir": download_dir,
    });
}

impl Backend {
    pub(super) fn migrate_preferences(&self) {
        if self.host.video_dir().is_none() {
            return;
        }
        let Some(appdata) = std::env::var_os("APPDATA") else {
            return;
        };
        let old = PathBuf::from(appdata).join("bili-desktop");
        let _guard = self.store.lock();
        for name in ["settings", "history"] {
            let dest = self.root.join(format!("{name}.json"));
            let src = old.join(format!("{name}.json"));
            if !dest.exists() {
                if let Ok(meta) = std::fs::symlink_metadata(&src) {
                    if meta.is_file() && meta.len() < 4 * 1024 * 1024 {
                        if let Ok(bytes) = std::fs::read(&src) {
                            if serde_json::from_slice::<Value>(&bytes).is_ok() {
                                let _ = std::fs::write(&dest, bytes);
                            }
                        }
                    }
                }
            }
        }
    }
    pub fn read(&self, name: &str, fallback: Value) -> Value {
        std::fs::read(self.root.join(format!("{name}.json")))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(fallback)
    }
    fn write_unlocked(&self, name: &str, value: &Value) -> Result<(), String> {
        let mut file =
            tempfile::NamedTempFile::new_in(&self.root).map_err(|_| "无法创建设置暂存文件")?;
        {
            let mut writer = BufWriter::new(file.as_file_mut());
            serde_json::to_writer(&mut writer, value).map_err(|_| "无法保存设置")?;
            writer.flush().map_err(|_| "无法写入设置")?;
        }
        file.as_file_mut()
            .sync_all()
            .map_err(|_| "无法刷新设置文件")?;
        file.persist(self.root.join(format!("{name}.json")))
            .map_err(|_| "无法发布设置文件")?;
        Ok(())
    }
    pub fn write(&self, name: &str, value: &Value) -> Result<(), String> {
        let _guard = self.store.lock();
        self.write_unlocked(name, value)
    }
    fn history_items(&self) -> Vec<Value> {
        match self.read("history", Value::Null) {
            Value::Array(items) => items,
            _ => Vec::new(),
        }
    }

    pub fn history_add(&self, entry: Value) -> Result<(), String> {
        let _guard = self.store.lock();
        let mut items = self.history_items();
        items.truncate(HISTORY_LIMIT - 1);
        items.insert(0, entry);
        self.write_unlocked("history", &Value::Array(items))
    }

    pub fn history_remove(&self, id: &str) {
        let _guard = self.store.lock();
        let mut items = self.history_items();
        let count = items.len();
        items.retain(|item| item["taskId"] != id);
        if count != items.len() {
            if let Err(error) = self.write_unlocked("history", &Value::Array(items)) {
                self.log(&format!("[history] {error}"));
            }
        }
    }

    /// 启动时清理异常退出遗留的任务暂存目录（下载目录与最近历史所在目录，超过24小时未修改）。
    pub fn cleanup_stale_temp(&self) {
        let mut folders = vec![PathBuf::from(text(&self.settings(), "downloadDir"))];
        for item in self.history_items().into_iter().take(100) {
            if let Some(parent) = Path::new(text(&item, "file")).parent() {
                if parent.is_absolute()
                    && !folders.iter().any(|f| f == parent)
                    && folders.len() < 20
                {
                    folders.push(parent.to_owned());
                }
            }
        }
        let removed: usize = folders
            .iter()
            .map(|folder| crate::output::cleanup_stale(folder, Duration::from_secs(24 * 3600)))
            .sum();
        if removed > 0 {
            self.log(&format!(
                "[startup] 已清理{removed}个异常退出遗留的暂存目录"
            ));
        }
    }
    fn default_folder(&self) -> PathBuf {
        self.host
            .video_dir()
            .unwrap_or_else(|| self.root.join("downloads"))
    }

    pub fn settings(&self) -> Value {
        let default_dir = self.default_folder();
        let mut settings = self.read("settings", json!({}));
        sanitize_settings(&mut settings, &default_dir);
        settings
    }
    pub fn download_folder(&self, value: &Value) -> Result<PathBuf, String> {
        let folder = value
            .as_str()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(text(&self.settings(), "downloadDir")));
        if !folder.is_absolute() || folder.as_os_str().is_empty() {
            return Err("无效的下载目录".into());
        }
        Ok(folder)
    }

    // 目录选择与外观保存可能同时完成，读取、合并和写回在同一个锁内。
    pub(super) fn update_settings(
        &self,
        changes: &Value,
        folder: Option<&Path>,
    ) -> Result<Value, String> {
        let default_dir = self.default_folder();
        let _guard = self.store.lock();
        let mut settings = self.read("settings", Value::Null);
        if !settings.is_object() {
            settings = json!({});
        }
        for key in [
            "theme",
            "mode",
            "color",
            "darkColor",
            "blur",
            "collapsed",
            "performance",
        ] {
            if !changes[key].is_null() {
                settings[key] = changes[key].clone();
            }
        }
        if let Some(folder) = folder {
            settings["downloadDir"] = json!(folder);
        }
        sanitize_settings(&mut settings, &default_dir);
        self.write_unlocked("settings", &settings)?;
        Ok(settings)
    }
    pub(super) fn wallpaper(&self) -> Value {
        std::fs::read(self.root.join("wallpaper.jpg"))
            .ok()
            .map(|bytes| {
                json!(format!(
                    "data:image/jpeg;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                ))
            })
            .unwrap_or(Value::Null)
    }
    pub(super) async fn import_wallpaper(&self) -> Result<Value, String> {
        let Some(file) = self
            .choose(false, "导入壁纸", &["jpg", "jpeg", "png", "webp"])
            .await?
        else {
            return Ok(Value::Null);
        };
        if tokio::fs::metadata(&file)
            .await
            .map_err(|_| "无法读取图片")?
            .len()
            > 20 * 1024 * 1024
        {
            return Err("图片过大".into());
        }
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let mut reader = image::ImageReader::open(&file)
                .map_err(|_| "无法读取图片")?
                .with_guessed_format()
                .map_err(|_| "无法识别图片")?;
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(128 * 1024 * 1024);
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            reader.limits(limits);
            let image = reader
                .decode()
                .map_err(|_| "图片无效或尺寸过大")?
                .thumbnail(2560, 1600);
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85)
                .encode_image(&image)
                .map_err(|_| "图片转换失败")?;
            std::fs::write(root.join("wallpaper.jpg"), bytes).map_err(|_| "壁纸保存失败")?;
            Ok(())
        })
        .await
        .map_err(|_| "壁纸处理失败")??;
        Ok(self.wallpaper())
    }
}
