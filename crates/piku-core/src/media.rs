mod bilibili;
mod external;
use crate::{
    backend::{now, text, Backend},
    links, output,
    process::{self, Progress},
    queue::Task,
};
pub use external::ExternalRecord;
mod transfer;
use serde_json::{json, Value};
use std::path::Path;
use tokio_util::sync::CancellationToken;

fn cancelled(cancel: &CancellationToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err("下载已取消".into())
    } else {
        Ok(())
    }
}
fn number(value: &Value) -> u64 {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0)
}
fn extension(opts: &Value) -> &'static str {
    match (opts["kind"].as_str(), opts["audioFormat"].as_str()) {
        (Some("audio"), Some("mp3")) => "mp3",
        (Some("audio"), _) => "m4a",
        _ => "mp4",
    }
}

fn strings(input: &[&str]) -> Vec<String> {
    input.iter().map(|s| (*s).into()).collect()
}
fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
impl Backend {
    pub async fn parse_input(
        &self,
        input: &str,
        access: &str,
        cancel: &CancellationToken,
        progress: Progress,
    ) -> Result<Value, String> {
        cancelled(cancel)?;
        let source = links::source(input)?;
        if source.platform != "bilibili" {
            return self.parse_external(source, access, cancel, progress).await;
        }
        self.parse_bili(source, cancel).await
    }
    pub async fn formats(
        &self,
        bvid: &str,
        cid: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        cancelled(cancel)?;
        if bvid.starts_with("external:") {
            return self
                .external_record(bvid)
                .ok_or("解析结果已过期，请重新解析")?
                .formats(cid);
        }
        self.bili_formats(bvid, cid, cancel).await
    }

    pub async fn download_media(
        &self,
        opts: &Value,
        task: &Task,
        progress: Progress,
    ) -> Result<Value, String> {
        cancelled(&task.cancel)?;
        let external_record = if text(opts, "bvid").starts_with("external:") {
            let record = task
                .external
                .clone()
                .or_else(|| self.external_record(text(opts, "bvid")))
                .ok_or("解析结果已过期，请重新解析")?;
            record.entry(&opts["cid"])?;
            Some(record)
        } else {
            None
        };
        tokio::fs::create_dir_all(&task.folder)
            .await
            .map_err(|_| "无法创建下载目录")?;
        let audio = opts["kind"] == "audio";
        let extension = extension(opts);
        // 单视频与批次都经过同一登记，彼此同名时单视频在下载前就报错，不会到发布时才失败。
        let target = self
            .reserve_target(
                task,
                &links::safe_name(text(opts, "title")),
                extension,
                opts["uniqueName"] == true,
            )
            .await?;
        let temp = output::task_directory(&task.folder)
            .map_err(|_| "无法创建下载暂存目录")?
            .keep();
        task.files.lock().temp = Some(temp.clone());
        let ffmpeg = self
            .runtime
            .ensure("ffmpeg.exe", &task.cancel, progress.clone())
            .await?;
        let file = if let Some(record) = &external_record {
            self.download_external(opts, task, &temp, &ffmpeg, record, progress.clone())
                .await?
        } else {
            self.download_bili(opts, task, &temp, &ffmpeg, extension, progress.clone())
                .await?
        };
        let meta = tokio::fs::metadata(&file)
            .await
            .map_err(|_| "下载组件未生成文件")?;
        if !meta.is_file() || meta.len() == 0 {
            return Err("下载组件未生成有效文件".into());
        }
        let video = if audio {
            Value::Null
        } else {
            process::inspect(&ffmpeg, &file, &task.cancel)
                .await
                .unwrap_or(Value::Null)
        };
        cancelled(&task.cancel)?;
        progress("正在发布文件".into(), 0, 0);
        let owned = task.files.clone();
        let cancel = task.cancel.clone();
        let destination = target.clone();
        let result = tokio::task::spawn_blocking(move || {
            output::publish(&file, &destination, &cancel, || owned.lock().owned = true)
        })
        .await
        .map_err(|_| "文件发布任务异常")?;
        if let Err(error) = result {
            if task.files.lock().owned {
                if error.kind() != std::io::ErrorKind::Interrupted {
                    task.files.lock().warning = Some("已保存，暂存文件清理失败".into());
                }
            } else if error.kind() == std::io::ErrorKind::AlreadyExists {
                return Err("同名文件已存在，请更换目录或文件名".into());
            } else {
                cancelled(&task.cancel)?;
                return Err(format!("文件保存失败：{error}"));
            }
        }
        let kind = if audio { "audio" } else { "video" };
        let mut history = json!({
            "taskId":task.id, "title":opts["title"], "qn":opts["qn"], "kind":kind,
            "format":extension, "video":video, "file":target, "date":now()
        });
        if let Some(record) = external_record {
            history["platform"] = json!(record.source.platform);
            history["url"] = json!(record.source.url);
        } else {
            history["bvid"] = opts["bvid"].clone();
        }
        if self.history_add(history).is_err() {
            let mut files = task.files.lock();
            match &mut files.warning {
                Some(warning) => warning.push_str("，历史保存失败"),
                None => files.warning = Some("已保存，历史保存失败".into()),
            }
        }
        Ok(json!({"file":target,"kind":kind,"video":video}))
    }
}
