use super::{Backend, BatchOptions, DownloadResult, Progress, Request, Task};
use crate::{backend::text, output};
use serde_json::{json, Value};
use std::sync::Arc;

impl Backend {
    /// 在获取画质之前登记规范链接。解析到同一视频的短链无需再次查询播放接口。
    pub(super) async fn claim_video(&self, task: &Task, key: String) -> Result<bool, String> {
        loop {
            let pending = {
                let mut q = self.queue.lock();
                if task.cancel.is_cancelled() {
                    return Err("下载已取消".into());
                }
                let Some(owner) = q.resolved.get(&key).cloned() else {
                    q.resolved.insert(key.clone(), task.id.clone());
                    q.jobs.get_mut(&task.id).unwrap().canonical = Some(key);
                    return Ok(true);
                };
                let prior = &q.jobs[&owner];
                if !prior.task.cancel.is_cancelled() || super::ended(&prior.view.state) {
                    q.jobs.get_mut(&task.id).unwrap().duplicate_of = Some(owner);
                    return Ok(false);
                }
                prior.done.subscribe()
            };
            // 取消可能与发布同时发生。等上一个任务确认结果，再决定是否接手。
            tokio::select! {
                _ = task.cancel.cancelled() => return Err("下载已取消".into()),
                _ = super::wait(pending) => {}
            }
        }
    }

    async fn prepare_batch(
        &self,
        task: &mut Task,
        input: &str,
        options: BatchOptions,
        progress: Progress,
    ) -> Result<Option<Value>, String> {
        let parsed = self
            .parse_input(input, options.access, &task.cancel, progress)
            .await?;
        let bvid = text(&parsed, "bvid");
        let page = parsed["pages"]
            .as_array()
            .and_then(|pages| pages.first())
            .ok_or("没有可下载的视频")?;
        let canonical = if bvid.starts_with("external:") {
            let record = self
                .external_record(bvid)
                .ok_or("解析结果已过期，请重新解析")?;
            let key = record.source.key.clone();
            task.external = Some(record);
            key
        } else {
            format!("bili:{bvid}")
        };
        self.change(&task.id, |job| {
            job.view.title = text(&parsed, "title").to_owned()
        });
        if !self.claim_video(task, canonical).await? {
            return Ok(None);
        }
        let formats = match &task.external {
            Some(record) => record.formats(&page["cid"])?,
            None => self.formats(bvid, &page["cid"], &task.cancel).await?,
        };
        let available: Vec<_> = formats["video"]
            .as_array()
            .ok_or("没有可用画质")?
            .iter()
            .filter(|format| format["available"] == true)
            .collect();
        let format = pick_format(&available, options.max_height).ok_or("当前视频没有可用画质")?;
        Ok(Some(json!({
            "folder": task.folder, "bvid": bvid, "cid": page["cid"], "qn": format["id"],
            "kind": "video", "title": parsed["title"], "platform": parsed["platform"],
            "uniqueName": true,
        })))
    }

    pub(super) async fn execute(self: Arc<Self>, id: String) {
        let (mut task, input, request) = {
            let mut q = self.queue.lock();
            let job = q.jobs.get_mut(&id).expect("已派发任务保留到收尾");
            (
                job.task.clone(),
                job.view.input.clone(),
                job.request.take().expect("任务只派发一次"),
            )
        };
        let progress = self.progress_for(&id);
        let mut skipped = false;
        let result = async {
            if task.cancel.is_cancelled() {
                return Err("下载已取消".into());
            }
            let opts = match request {
                Request::Single(opts) => opts,
                Request::Batch(options) => {
                    self.change(&id, |job| {
                        job.view.state = "parsing".into();
                        job.view.label = "正在解析".into();
                    });
                    let Some(opts) = self
                        .prepare_batch(&mut task, &input, options, progress.clone())
                        .await?
                    else {
                        skipped = true;
                        return Err("重复视频，已跳过".into());
                    };
                    opts
                }
            };
            self.change(&id, |job| {
                job.view.state = "downloading".into();
                job.view.label = "正在下载".into();
                job.view.received = 0;
                job.view.total = 0;
                job.view.progress = 0.0;
                job.view.speed = 0.0;
            });
            self.download_media(&opts, &task, progress).await
        }
        .await;

        self.finish_task(task, result, skipped).await;
        self.pump();
    }

    pub(super) async fn finish_task(&self, task: Task, result: DownloadResult, skipped: bool) {
        let id = task.id.clone();
        self.queue.lock().jobs.get_mut(&id).unwrap().finishing = true;
        let files = task.files.lock().clone();
        let cancelled = task.cancel.is_cancelled() && !files.owned;
        let cleanup = output::cleanup_temp(&task.folder, files.temp).await.err();
        let cleanup_failed = cleanup.is_some();
        let mut warning = String::new();
        let final_result = match result {
            Ok(mut value) if !cancelled && !skipped => {
                warning = join_warnings(files.warning, cleanup);
                value["taskId"] = json!(id);
                if !warning.is_empty() {
                    value["warning"] = json!(warning);
                }
                Ok(value)
            }
            outcome => Err(cleanup.unwrap_or_else(|| {
                if cancelled {
                    "下载已取消".into()
                } else {
                    outcome.err().unwrap_or_else(|| "下载失败".into())
                }
            })),
        };
        let published = final_result.is_ok();
        let view = {
            let mut q = self.queue.lock();
            q.revision += 1;
            let revision = q.revision;
            let canonical = {
                let job = q.jobs.get_mut(&id).unwrap();
                job.view.state = final_state(published, cleanup_failed, cancelled, skipped).into();
                job.view.label = match job.view.state.as_str() {
                    "completed" => "下载完成",
                    "cancelled" => "已取消",
                    "skipped" => "重复，已跳过",
                    _ => "失败",
                }
                .into();
                job.view.file = final_result
                    .as_ref()
                    .ok()
                    .and_then(|r| r["file"].as_str())
                    .unwrap_or_default()
                    .into();
                job.view.error = if published {
                    warning
                } else {
                    final_result.as_ref().err().cloned().unwrap_or_default()
                };
                job.view.progress = if published { 100.0 } else { 0.0 };
                job.view.speed = 0.0;
                job.view.revision = revision;
                job.done.send_replace(Some(final_result));
                if !published {
                    job.canonical.take()
                } else {
                    None
                }
            };
            if let Some(key) = canonical {
                if q.resolved.get(&key) == Some(&id) {
                    q.resolved.remove(&key);
                }
            }
            q.running = q.running.saturating_sub(1);
            let view = q.jobs[&id].view.clone();
            q.forget_single(&view);
            view
        };
        if (view.state == "failed" && view.source == "batch")
            || (view.state == "completed" && !view.error.is_empty())
        {
            self.log(&format!(
                "[task {} {} {}] {}",
                view.source, view.platform, view.state, view.error
            ));
        }
        self.emit("downloadState", json!(view));
        if !published && view.source == "single" {
            self.emit(
                "progress",
                json!({
                    "taskId":view.task_id, "source":view.source, "label":view.label,
                    "received":0, "total":0,
                }),
            );
        }
    }
}

/// 上限内按短边高度选最高档，同高度保留平台优先级。超限时退到最低的已知档。
pub(super) fn pick_format<'a>(available: &[&'a Value], maximum: u64) -> Option<&'a Value> {
    if maximum == 0 {
        return available.first().copied();
    }
    let mut best = None;
    let mut lowest = None;
    for &format in available {
        let Some(height) = format["height"].as_u64().filter(|height| *height > 0) else {
            continue;
        };
        if height <= maximum && best.is_none_or(|(h, _)| height > h) {
            best = Some((height, format));
        }
        if lowest.is_none_or(|(h, _)| height < h) {
            lowest = Some((height, format));
        }
    }
    best.or(lowest)
        .map(|(_, format)| format)
        .or_else(|| available.last().copied())
}

/// 任务收尾状态：已发布即完成（清理问题记为警告）；未发布时清理失败优先于取消与跳过。
pub(super) fn final_state(
    published: bool,
    cleanup_failed: bool,
    cancelled: bool,
    skipped: bool,
) -> &'static str {
    if published {
        "completed"
    } else if cleanup_failed {
        "failed"
    } else if cancelled {
        "cancelled"
    } else if skipped {
        "skipped"
    } else {
        "failed"
    }
}
pub(super) fn join_warnings(file_warning: Option<String>, cleanup_error: Option<String>) -> String {
    [file_warning, cleanup_error]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("；")
}
