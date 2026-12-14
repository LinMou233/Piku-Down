mod worker;

use crate::{
    backend::{text, Backend},
    links,
    media::ExternalRecord,
    process::Progress,
};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
type DownloadResult = Result<Value, String>;
type Completion = watch::Receiver<Option<DownloadResult>>;
const BATCH_LIMIT: usize = 300;
const SUBMISSION_LIMIT: usize = 100;

#[derive(Clone, Copy)]
struct BatchOptions {
    access: &'static str,
    max_height: u64,
}

impl BatchOptions {
    fn parse(settings: &Value) -> Result<Self, String> {
        let access = match settings["access"].as_str().unwrap_or("public") {
            "public" => "public",
            "session" => "session",
            _ => return Err("无效的访问方式".into()),
        };
        let max_height = settings["maxHeight"].as_u64().unwrap_or(0);
        if !matches!(max_height, 0 | 360 | 720 | 1080) {
            return Err("无效的画质上限".into());
        }
        Ok(Self { access, max_height })
    }
}

enum Request {
    Single(Value),
    Batch(BatchOptions),
}

#[derive(Default, Clone)]
pub struct TaskFiles {
    pub temp: Option<PathBuf>,
    pub target: Option<PathBuf>,
    pub owned: bool,
    pub warning: Option<String>,
}
#[derive(Clone)]
pub struct Task {
    pub id: String,
    pub folder: PathBuf,
    pub cancel: CancellationToken,
    pub files: Arc<Mutex<TaskFiles>>,
    /// 加入队列（单视频）或解析完成（批次）时取得的X/YouTube解析结果。
    /// 任务排队较久时不受解析缓存30分钟过期或20条上限淘汰影响。
    pub external: Option<ExternalRecord>,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    pub task_id: String,
    pub source: String,
    pub input: String,
    pub title: String,
    pub platform: String,
    pub state: String,
    pub label: String,
    pub received: u64,
    pub total: u64,
    pub progress: f64,
    pub speed: f64,
    pub file: String,
    pub error: String,
    pub revision: u64,
}
pub struct Job {
    pub view: JobView,
    pub task: Task,
    request: Option<Request>,
    pub started: bool,
    pub finishing: bool,
    pub canonical: Option<String>,
    pub duplicate_of: Option<String>,
    pub done: watch::Sender<Option<DownloadResult>>,
    last_bytes: u64,
    last_time: Instant,
    last_emit: Instant,
}
pub struct Queue {
    pub jobs: HashMap<String, Job>,
    pub order: Vec<String>,
    pub inputs: HashMap<String, String>,
    pub resolved: HashMap<String, String>,
    pub concurrency: usize,
    pub running: usize,
    pub paused: bool,
    pub closing: bool,
    pub revision: u64,
}
impl Default for Queue {
    fn default() -> Self {
        Self {
            jobs: HashMap::new(),
            order: vec![],
            inputs: HashMap::new(),
            resolved: HashMap::new(),
            concurrency: 1,
            running: 0,
            paused: true,
            closing: false,
            revision: 0,
        }
    }
}
pub fn ended(state: &str) -> bool {
    matches!(state, "completed" | "cancelled" | "failed" | "skipped")
}
impl Queue {
    fn insert(
        &mut self,
        id: String,
        folder: PathBuf,
        input: String,
        platform: String,
        request: Request,
        external: Option<ExternalRecord>,
    ) -> (JobView, Completion) {
        self.revision += 1;
        let (source, title) = match &request {
            Request::Single(opts) => ("single", text(opts, "title").to_owned()),
            Request::Batch(_) => ("batch", input.clone()),
        };
        let view = JobView {
            task_id: id.clone(),
            source: source.into(),
            input,
            title,
            platform,
            state: "queued".into(),
            label: "排队中".into(),
            received: 0,
            total: 0,
            progress: 0.0,
            speed: 0.0,
            file: String::new(),
            error: String::new(),
            revision: self.revision,
        };
        let (done, receiver) = watch::channel(None);
        let job = Job {
            view: view.clone(),
            task: Task {
                id: id.clone(),
                folder,
                cancel: CancellationToken::new(),
                files: Arc::new(Mutex::new(TaskFiles::default())),
                external,
            },
            request: Some(request),
            started: false,
            finishing: false,
            canonical: None,
            duplicate_of: None,
            done,
            last_bytes: 0,
            last_time: Instant::now(),
            last_emit: Instant::now() - Duration::from_secs(1),
        };
        self.order.push(id.clone());
        self.jobs.insert(id, job);
        (view, receiver)
    }

    fn forget_single(&mut self, view: &JobView) {
        if view.source == "single" && ended(&view.state) {
            self.jobs.remove(&view.task_id);
            self.order.retain(|id| *id != view.task_id);
        }
    }

    pub fn has_work(&self) -> bool {
        self.jobs.values().any(|job| !ended(&job.view.state))
    }
    /// 已派发（解析、下载或收尾中）且未结束的指定平台任务；只在排队、尚未开始的不算。
    pub fn has_started_platform_work(&self, platform: &str) -> bool {
        self.jobs
            .values()
            .any(|job| job.started && job.view.platform == platform && !ended(&job.view.state))
    }
    /// 其他未结束任务已登记的目标文件。
    fn reserved_targets(&self, id: &str) -> Vec<PathBuf> {
        self.jobs
            .values()
            .filter(|job| job.task.id != id && !ended(&job.view.state))
            .filter_map(|job| job.task.files.lock().target.clone())
            .collect()
    }
    /// 单视频任务优先于排队中的批次任务，只等待空出的并发名额，不排在整个批次之后。
    pub fn dispatchable(&self) -> Vec<String> {
        if self.closing {
            return vec![];
        }
        let ready = |source: &'static str| {
            self.order.iter().filter(move |id| {
                let j = &self.jobs[*id];
                j.view.source == source
                    && j.view.state == "queued"
                    && !j.started
                    && !j.finishing
                    && !(source == "batch" && self.paused)
            })
        };
        ready("single")
            .chain(ready("batch"))
            .take(self.concurrency.saturating_sub(self.running))
            .cloned()
            .collect()
    }
    fn can_resubmit(&self, id: &str) -> bool {
        let Some(job) = self.jobs.get(id) else {
            return true;
        };
        if matches!(job.view.state.as_str(), "failed" | "cancelled") {
            return true;
        }
        job.view.state == "skipped"
            && job
                .duplicate_of
                .as_ref()
                .and_then(|id| self.jobs.get(id))
                .is_some_and(|j| matches!(j.view.state.as_str(), "failed" | "cancelled"))
    }
}
impl Backend {
    pub fn snapshot(&self) -> Value {
        let (revision, concurrency, paused, running, tasks) = {
            let q = self.queue.lock();
            let tasks = q
                .order
                .iter()
                .map(|id| q.jobs[id].view.clone())
                .collect::<Vec<_>>();
            (q.revision, q.concurrency, q.paused, q.running, tasks)
        };
        json!({
            "revision": revision, "concurrency": concurrency, "paused": paused,
            "running": running, "tasks": tasks,
        })
    }

    pub fn set_paused(&self, paused: bool) {
        let mut q = self.queue.lock();
        q.paused = paused;
        q.revision += 1;
    }
    fn change(&self, id: &str, update: impl FnOnce(&mut Job)) {
        let view = {
            let mut q = self.queue.lock();
            let revision = q.revision + 1;
            let Some(job) = q.jobs.get_mut(id) else {
                return;
            };
            if job.task.cancel.is_cancelled() || job.finishing || ended(&job.view.state) {
                return;
            }
            update(job);
            job.view.revision = revision;
            let view = job.view.clone();
            q.revision = revision;
            view
        };
        self.emit("downloadState", json!(view));
    }
    pub fn progress_for(self: &Arc<Self>, id: &str) -> Progress {
        let this = self.clone();
        let id = id.to_owned();
        Arc::new(move |label, received, total| this.progress(&id, label, received, total))
    }
    fn progress(&self, id: &str, label: String, received: u64, total: u64) {
        let view = {
            let mut q = self.queue.lock();
            let Some(job) = q.jobs.get(id) else {
                return;
            };
            if job.finishing || ended(&job.view.state) || job.task.cancel.is_cancelled() {
                return;
            }
            if job.last_emit.elapsed() < Duration::from_millis(100)
                && label == job.view.label
                && (total == 0 || received != total)
            {
                return;
            }
            q.revision += 1;
            let revision = q.revision;
            let job = q.jobs.get_mut(id).unwrap();
            if label != job.view.label || received < job.last_bytes {
                job.last_bytes = 0;
                job.last_time = Instant::now();
                job.view.speed = 0.0;
            }
            let seconds = job.last_time.elapsed().as_secs_f64();
            if seconds >= 0.1 {
                job.view.speed = received.saturating_sub(job.last_bytes) as f64 / seconds;
                job.last_time = Instant::now();
                job.last_bytes = received;
            }
            job.last_emit = Instant::now();
            job.view.label = label;
            job.view.received = received;
            job.view.total = total;
            job.view.progress = if total > 0 {
                (received as f64 / total as f64 * 100.0).min(99.9)
            } else {
                0.0
            };
            if job.view.label.contains("合并")
                || job.view.label.contains("处理音")
                || job.view.label.contains("发布")
            {
                job.view.state = "merging".into();
            }
            job.view.revision = revision;
            job.view.clone()
        };
        self.emit("downloadState", json!(view));
        if view.source == "single" {
            self.emit(
                "progress",
                json!({
                    "taskId":view.task_id, "source":view.source, "label":view.label,
                    "received":view.received, "total":view.total,
                }),
            );
        }
    }
    pub fn add_batch(self: &Arc<Self>, input: &str, settings: Value) -> Result<Value, String> {
        let options = BatchOptions::parse(&settings)?;
        let folder = self.download_folder(&settings["folder"])?;
        let lines: Vec<_> = input
            .lines()
            .enumerate()
            .map(|(i, s)| (i + 1, s.trim()))
            .filter(|(_, s)| !s.is_empty())
            .take(SUBMISSION_LIMIT + 1)
            .collect();
        if lines.is_empty() || lines.len() > SUBMISSION_LIMIT {
            return Err(format!("每次请输入1～{SUBMISSION_LIMIT}行链接"));
        }
        let pending: Vec<_> = lines
            .into_iter()
            .map(|(line, raw)| (line, raw, links::source(raw)))
            .collect();
        let mut views = Vec::with_capacity(pending.len());
        let (mut duplicates, mut invalid, mut resubmitted) = (vec![], vec![], vec![]);

        // 解析在锁外完成。同一批的去重、容量检查和入列一次提交，事件在解锁后发送。
        {
            let _changes = self.account_changes.lock();
            let mut queue = self.queue.lock();
            if queue.closing {
                return Err("程序正在关闭".into());
            }
            let mut count = queue
                .jobs
                .values()
                .filter(|j| j.view.source == "batch")
                .count();
            for (line, input, parsed) in pending {
                let parsed = match parsed {
                    Ok(source) => source,
                    Err(error) => {
                        invalid.push(json!({"line":line,"input":input,"error":error}));
                        continue;
                    }
                };
                let previous = queue.inputs.get(&parsed.key);
                if previous.is_some_and(|id| !queue.can_resubmit(id)) {
                    duplicates.push(json!({"line":line,"input":input}));
                    continue;
                }
                if count >= BATCH_LIMIT {
                    invalid.push(json!({"line":line,"input":input,
                        "error":format!("队列已满（{BATCH_LIMIT}项）")}));
                    continue;
                }
                if previous.is_some() {
                    resubmitted.push(json!({"line":line,"input":input}));
                }
                let id = uuid::Uuid::new_v4().to_string();
                queue.inputs.insert(parsed.key, id.clone());
                let (view, _) = queue.insert(
                    id,
                    folder.clone(),
                    parsed.url,
                    parsed.platform,
                    Request::Batch(options),
                    None,
                );
                views.push(view);
                count += 1;
            }
        }
        let mut added = Vec::with_capacity(views.len());
        for view in views {
            self.emit("downloadState", json!(view));
            added.push(view.task_id);
        }
        self.pump();
        Ok(json!({
            "added":added, "duplicates":duplicates, "invalid":invalid, "resubmitted":resubmitted,
        }))
    }

    fn queue_single(&self, opts: Value) -> Result<(String, Completion), String> {
        let folder = self.download_folder(&opts["folder"])?;
        let id = match opts["taskId"].as_str() {
            Some(id) => uuid::Uuid::parse_str(id).map_err(|_| "无效的taskId")?,
            None => uuid::Uuid::new_v4(),
        }
        .to_string();
        let (view, receiver) = {
            let _changes = self.account_changes.lock();
            let key = text(&opts, "bvid");
            let external = if key.starts_with("external:") {
                Some(
                    self.external_record(key)
                        .ok_or("解析结果已过期，请重新解析")?,
                )
            } else {
                None
            };
            let platform = external
                .as_ref()
                .map(|record| record.source.platform.clone())
                .unwrap_or_else(|| "bilibili".into());
            let mut queue = self.queue.lock();
            if queue.closing {
                return Err("程序正在关闭".into());
            }
            if queue.jobs.contains_key(&id) {
                return Err("重复的taskId".into());
            }
            if queue
                .jobs
                .values()
                .any(|j| j.view.source == "single" && !ended(&j.view.state))
            {
                return Err("已有单视频任务正在运行".into());
            }
            // 入列时订阅，取消和清空队列不影响已经取得的结果接收端。
            queue.insert(
                id.clone(),
                folder,
                String::new(),
                platform,
                Request::Single(opts),
                external,
            )
        };
        self.emit("downloadState", json!(view));
        Ok((id, receiver))
    }

    pub async fn single(self: &Arc<Self>, opts: Value) -> DownloadResult {
        let (_, receiver) = self.queue_single(opts)?;
        self.pump();
        wait(receiver).await
    }

    pub fn pump(self: &Arc<Self>) {
        let ids = {
            let _changes = self.account_changes.lock();
            let mut q = self.queue.lock();
            let ids = q.dispatchable();
            for id in &ids {
                q.jobs.get_mut(id).unwrap().started = true;
            }
            q.running += ids.len();
            ids
        };
        for id in ids {
            let this = self.clone();
            tokio::spawn(this.execute(id));
        }
    }
    pub async fn cancel(self: &Arc<Self>, id: Option<&str>) -> Result<Value, String> {
        let candidate = {
            let q = self.queue.lock();
            id.map(str::to_owned).or_else(|| {
                q.order
                    .iter()
                    .find(|id| {
                        let job = &q.jobs[*id];
                        job.view.source == "single" && !ended(&job.view.state)
                    })
                    .cloned()
            })
        };
        let Some(id) = candidate else {
            return Ok(json!({"cancelled":false,"deleted":false}));
        };
        let (receiver, cancel, view) = {
            let mut q = self.queue.lock();
            let Some(job) = q.jobs.get_mut(&id) else {
                return Ok(json!({"cancelled":false,"deleted":false}));
            };
            if ended(&job.view.state) {
                return Ok(json!({"cancelled":false,"deleted":false}));
            }
            let finishing = job.finishing || job.task.files.lock().owned;
            if !finishing {
                job.task.cancel.cancel();
            }
            let receiver = job.done.subscribe();
            let cancel = job.task.cancel.clone();
            let queued = !job.started;
            let view = if !queued && !finishing {
                // 运行中的任务立即显示取消状态，清理完成后由execute写入最终结果。
                q.revision += 1;
                let rev = q.revision;
                let j = q.jobs.get_mut(&id).unwrap();
                j.view.label = "正在取消并清理".into();
                j.view.speed = 0.0;
                j.view.revision = rev;
                Some(j.view.clone())
            } else if queued {
                q.revision += 1;
                let rev = q.revision;
                let j = q.jobs.get_mut(&id).unwrap();
                j.finishing = true;
                j.view.state = "cancelled".into();
                j.view.label = "已取消".into();
                j.view.revision = rev;
                j.done.send_replace(Some(Err("下载已取消".into())));
                let view = j.view.clone();
                q.forget_single(&view);
                Some(view)
            } else {
                None
            };
            (receiver, cancel, view)
        };
        if let Some(view) = view {
            self.emit("downloadState", json!(view));
        }
        let result = wait(receiver).await;
        if cancel.is_cancelled() {
            if let Err(error) = &result {
                if error != "下载已取消" {
                    return Err(error.clone());
                }
            }
        }
        let cancelled = cancel.is_cancelled() && result.is_err();
        Ok(json!({"cancelled":cancelled,"deleted":cancelled}))
    }
    pub async fn cancel_all(self: &Arc<Self>, batch_only: bool) -> Result<(), String> {
        let ids = {
            let q = self.queue.lock();
            q.order
                .iter()
                .filter(|id| {
                    let j = &q.jobs[*id];
                    !ended(&j.view.state) && (!batch_only || j.view.source == "batch")
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        let results =
            futures_util::future::join_all(ids.iter().map(|id| self.cancel(Some(id)))).await;
        for result in results {
            result?;
        }
        Ok(())
    }
    /// 选定目标文件并登记，其他未结束任务已登记的目标视为占用。批次（numbered）同名时
    /// 依次尝试「标题 (2)」…「标题 (99)」；单视频不改名，同名在下载前就报错。
    /// 磁盘检查在队列锁外进行，锁内只读取与登记，慢速或断开的磁盘不会卡住整个队列。
    pub async fn reserve_target(
        &self,
        task: &Task,
        stem: &str,
        extension: &str,
        numbered: bool,
    ) -> Result<PathBuf, String> {
        let stem: Arc<str> = stem.into();
        let extension: Arc<str> = extension.into();
        for _ in 0..10 {
            let reserved = self.queue.lock().reserved_targets(&task.id);
            let folder = task.folder.clone();
            let stem = stem.clone();
            let extension = extension.clone();
            let cancel = task.cancel.clone();
            let free = tokio::task::spawn_blocking(move || {
                for n in 1..=if numbered { 99 } else { 1 } {
                    if cancel.is_cancelled() {
                        return Err("下载已取消");
                    }
                    let candidate = folder.join(numbered_name(&stem, n, &extension));
                    if reserved.iter().any(|r| same_file_name(r, &candidate)) {
                        continue;
                    }
                    match std::fs::symlink_metadata(&candidate) {
                        Ok(_) => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            return Ok(Some(candidate))
                        }
                        Err(_) => return Err("无法检查目标文件"),
                    }
                }
                Ok(None)
            })
            .await
            .map_err(|_| "无法检查目标文件")??;
            let Some(candidate) = free else {
                return Err(if numbered {
                    "同名文件过多，请更换下载目录"
                } else {
                    "同名文件已存在，请更换目录或文件名"
                }
                .into());
            };
            // 磁盘检查期间其他任务可能登记了同一名称，锁内复查后再登记。
            let registered = {
                let q = self.queue.lock();
                let taken = q
                    .reserved_targets(&task.id)
                    .iter()
                    .any(|r| same_file_name(r, &candidate));
                if !taken {
                    task.files.lock().target = Some(candidate.clone());
                }
                !taken
            };
            if registered {
                return Ok(candidate);
            }
        }
        Err("无法选定目标文件，请稍后重试".into())
    }
    pub fn clear_queue(&self) -> Result<Value, String> {
        let mut q = self.queue.lock();
        if q.jobs
            .values()
            .any(|j| j.view.source == "batch" && !ended(&j.view.state))
        {
            return Err("请先等待或取消批次任务".into());
        }
        q.jobs.retain(|_, j| !ended(&j.view.state));
        let remaining = q
            .jobs
            .keys()
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        q.order.retain(|id| remaining.contains(id));
        q.inputs.clear();
        q.resolved.clear();
        q.paused = true;
        q.revision += 1;
        drop(q);
        Ok(self.snapshot())
    }
}
/// n=1时为「标题.扩展名」，否则为「标题 (n).扩展名」。加序号时先按序号长度截短标题，
/// 文件名主体不超过safe_name的上限，路径不会因序号变长。
fn numbered_name(stem: &str, n: u32, extension: &str) -> String {
    if n == 1 {
        return format!("{stem}.{extension}");
    }
    let suffix = format!(" ({n})");
    let budget = links::NAME_UNITS.saturating_sub(suffix.encode_utf16().count());
    let mut units = 0;
    let stem: String = stem
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= budget
        })
        .collect();
    format!("{stem}{suffix}.{extension}")
}
fn same_file_name(a: &std::path::Path, b: &std::path::Path) -> bool {
    // Windows文件名不区分大小写。
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}
async fn wait(mut receiver: Completion) -> DownloadResult {
    loop {
        let value = receiver.borrow().clone();
        if let Some(result) = value {
            return result;
        }
        receiver.changed().await.map_err(|_| "任务状态连接已关闭")?;
    }
}

#[cfg(test)]
mod tests;
