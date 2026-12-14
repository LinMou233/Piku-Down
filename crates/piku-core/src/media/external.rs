use super::{cancelled, number, path_string, strings};
use crate::{
    backend::{text, Backend},
    links, output,
    process::{self, Progress},
    queue::Task,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct ExternalRecord {
    pub source: links::Source,
    pub access: String,
    pub created: Instant,
    pub entries: Arc<[Value]>,
}

type FormatGroup = (u64, u32, bool);

fn playable(format: &Value) -> bool {
    format["has_drm"] != true
        && format["ext"] != "mhtml"
        && !text(format, "url").is_empty()
        && !text(format, "acodec").starts_with("iamf")
}

fn has_audio(format: &Value) -> bool {
    playable(format)
        && match text(format, "acodec") {
            "none" => false,
            "" => ["audio_channels", "asr", "abr"]
                .iter()
                .any(|field| format[*field].as_f64().is_some_and(|n| n > 0.0)),
            _ => true,
        }
}

fn live(info: &Value) -> bool {
    info["is_live"] == true
        || matches!(
            text(info, "live_status"),
            "is_live" | "is_upcoming" | "post_live"
        )
}

fn external_formats(info: &Value) -> Vec<Value> {
    let mut groups: HashMap<FormatGroup, (f64, Value)> = HashMap::new();
    for format in info["formats"].as_array().into_iter().flatten() {
        let id = text(format, "format_id");
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
            || !playable(format)
            || format["vcodec"] == "none"
            || (format["vcodec"].is_null()
                && number(&format["height"]) == 0
                && number(&format["width"]) == 0)
        {
            continue;
        }
        let height = number(&format["height"]);
        let fps = format["fps"].as_f64().unwrap_or(0.0);
        let hdr = !["", "SDR", "unknown"].contains(&text(format, "dynamic_range"));
        let key = (height, fps.round() as u32, hdr);
        let score =
            if format["ext"] == "mp4" { 1e9 } else { 0.0 } + format["tbr"].as_f64().unwrap_or(0.0);
        if groups
            .get(&key)
            .is_some_and(|(previous, _)| *previous >= score)
        {
            continue;
        }
        let mut label = if height > 0 {
            format!("{height}p")
        } else {
            "原画".into()
        };
        if fps >= 49.0 {
            label.push_str(&format!("·{}fps", fps.round()));
        }
        if hdr {
            label.push_str("·HDR");
        }
        // height供批次画质上限比较，与B站一致按短边（竖屏1080×1920算1080）；label仍显示像素高度。
        let width = number(&format["width"]);
        let short = if width > 0 && height > 0 {
            width.min(height)
        } else {
            height
        };
        let option = json!({
            "id":id, "height":short, "fps":fps, "label":label,
            "available":true, "hasAudio":has_audio(format),
        });
        groups.insert(key, (score, option));
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by(|a, b| {
        number(&b.1["height"])
            .cmp(&number(&a.1["height"]))
            .then_with(|| {
                b.1["fps"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .total_cmp(&a.1["fps"].as_f64().unwrap_or(0.0))
            })
            .then_with(|| b.0.total_cmp(&a.0))
            .then_with(|| text(&a.1, "id").cmp(text(&b.1, "id")))
    });
    groups.into_iter().map(|(_, value)| value).collect()
}

impl ExternalRecord {
    pub(super) fn entry(&self, cid: &Value) -> Result<&Value, String> {
        self.entries
            .iter()
            .find(|entry| entry["cid"] == *cid)
            .ok_or_else(|| "请选择要下载的视频".into())
    }

    pub(crate) fn formats(&self, cid: &Value) -> Result<Value, String> {
        let entry = self.entry(cid)?;
        Ok(json!({"video":entry["video"],"audio":entry["audio"]}))
    }
}

fn external_entries(info: &Value) -> Result<Vec<Value>, String> {
    if live(info) {
        return Err("请在直播结束后下载".into());
    }
    let items = info["entries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(info));
    let mut entries = Vec::new();
    for (index, item) in items.iter().take(20).enumerate() {
        if !item.is_object() || live(item) {
            continue;
        }
        let video = external_formats(item);
        let audio = item["formats"]
            .as_array()
            .is_some_and(|formats| formats.iter().any(has_audio));
        if video.is_empty() && !audio {
            continue;
        }
        entries.push(json!({
            "cid":uuid::Uuid::new_v4().to_string(),
            "index":item["playlist_index"].as_u64().unwrap_or(index as u64 + 1),
            "title":item["title"].as_str().or_else(||info["title"].as_str()).unwrap_or("未命名视频"),
            "owner":item["uploader"].as_str().or_else(||item["channel"].as_str())
                .or_else(||info["uploader"].as_str()).unwrap_or_default(),
            "cover":item["thumbnail"].as_str().or_else(||info["thumbnail"].as_str()).unwrap_or_default(),
            "duration":item["duration"].as_f64().unwrap_or(0.0),
            "video":video, "audio":audio
        }));
    }
    if entries.is_empty() {
        return Err("没有可下载的媒体".into());
    }
    Ok(entries)
}

const CACHE_TTL: Duration = Duration::from_secs(1800);
const CACHE_LIMIT: usize = 20;

impl Backend {
    async fn extractor(
        &self,
        cancel: &CancellationToken,
        progress: Progress,
    ) -> Result<(PathBuf, Vec<String>), String> {
        let exe = self
            .runtime
            .ensure("yt-dlp.exe", cancel, progress.clone())
            .await?;
        let js = self.runtime.ensure("qjs.exe", cancel, progress).await?;
        let mut args = strings(&[
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-playlist",
            "--no-warnings",
            "--no-cache-dir",
            "--encoding",
            "utf-8",
            "--no-color",
            "--socket-timeout",
            "25",
            "--retries",
            "2",
            "--fragment-retries",
            "2",
            "--no-js-runtimes",
            "--js-runtimes",
        ]);
        args.push(format!("quickjs:{}", js.display()));
        Ok((exe, args))
    }
    pub(super) async fn parse_external(
        &self,
        source: links::Source,
        access: &str,
        cancel: &CancellationToken,
        progress: Progress,
    ) -> Result<Value, String> {
        let epoch = self.external_version(&source.platform);
        let access = if access.is_empty() { "public" } else { access };
        let cookie = self.cookie_file(&source.platform, access)?;
        let (exe, mut args) = self.extractor(cancel, progress).await?;
        if let Some(cookie) = &cookie {
            args.extend(["--cookies".into(), path_string(cookie.path())]);
        }
        args.extend(strings(&[
            "--dump-single-json",
            "--skip-download",
            "--playlist-items",
            "1:20",
            "--",
        ]));
        args.push(source.url.clone());
        let bytes = process::run(&exe, &args, cancel, Duration::from_secs(120), None).await?;
        let info: Value = serde_json::from_slice(&bytes).map_err(|_| "下载组件返回无效视频信息")?;
        let entries = external_entries(&info)?;
        let first = &entries[0];
        let key = format!("external:{}", uuid::Uuid::new_v4());
        let pages = entries
            .iter()
            .enumerate()
            .map(|(i, item)| json!({"cid":item["cid"], "page":i+1, "part":item["title"]}))
            .collect::<Vec<_>>();
        let result = json!({
            "platform":source.platform, "bvid":key,
            "title":info["title"].as_str().unwrap_or(text(first,"title")),
            "owner":first["owner"], "cover":first["cover"],
            "duration":first["duration"], "pages":pages,
        });
        cancelled(cancel)?;
        self.cache_external(
            key,
            ExternalRecord {
                source,
                access: access.into(),
                created: Instant::now(),
                entries: entries.into(),
            },
            epoch,
        )?;
        Ok(result)
    }

    fn cache_external(
        &self,
        key: String,
        record: ExternalRecord,
        epoch: u64,
    ) -> Result<(), String> {
        let mut parsed = self.parsed.lock();
        if record.access == "session" && self.external_version(&record.source.platform) != epoch {
            return Err("账号已变更，请重新解析".into());
        }
        parsed.retain(|_, record| record.created.elapsed() < CACHE_TTL);
        while parsed.len() >= CACHE_LIMIT {
            if let Some(oldest) = parsed
                .iter()
                .min_by_key(|(_, r)| r.created)
                .map(|(k, _)| k.clone())
            {
                parsed.remove(&oldest);
            }
        }
        parsed.insert(key, record);
        Ok(())
    }
    /// 取出仍在有效期内的解析结果。
    pub fn external_record(&self, key: &str) -> Option<ExternalRecord> {
        self.parsed
            .lock()
            .get(key)
            .filter(|r| r.created.elapsed() < CACHE_TTL)
            .cloned()
    }
    pub(super) async fn download_external(
        &self,
        opts: &Value,
        task: &Task,
        temp: &Path,
        ffmpeg: &Path,
        record: &ExternalRecord,
        progress: Progress,
    ) -> Result<PathBuf, String> {
        let entry = record.entry(&opts["cid"])?;
        let extension = super::extension(opts);
        let cookie = self.cookie_file(&record.source.platform, &record.access)?;
        let (exe, mut args) = self.extractor(&task.cancel, progress.clone()).await?;
        if let Some(cookie) = &cookie {
            args.extend(["--cookies".into(), path_string(cookie.path())]);
        }
        let audio = opts["kind"] == "audio";
        if audio {
            if entry["audio"] != true {
                return Err("这个视频没有可用音轨".into());
            }
            args.extend(strings(&[
                "-f",
                "bestaudio[acodec!^=?iamf]/best[acodec!^=?iamf]",
                "-x",
                "--audio-format",
                extension,
                "--audio-quality",
                if extension == "mp3" { "320K" } else { "0" },
            ]));
        } else {
            let qn = opts["qn"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| opts["qn"].to_string());
            let selected = entry["video"]
                .as_array()
                .and_then(|a| a.iter().find(|v| v["id"] == qn))
                .ok_or("所选画质不可用，请重新解析")?;
            let selection = if selected["hasAudio"] == true {
                qn.clone()
            } else {
                format!(
                    "{qn}+bestaudio[ext=m4a][acodec!^=?iamf]/{qn}+bestaudio[acodec!^=?iamf]/{qn}"
                )
            };
            args.extend(["-f".into(), selection]);
            args.extend(strings(&[
                "--merge-output-format",
                "mp4",
                "--remux-video",
                "mp4",
            ]));
        }
        args.extend([
            "--ffmpeg-location".into(),
            path_string(ffmpeg),
            "--playlist-items".into(),
            entry["index"].to_string(),
        ]);
        args.extend(strings(&[
            "--no-simulate",
            "--no-overwrites",
            // 4K／HDR常为HLS或DASH分段，默认逐段下载很慢。
            "--concurrent-fragments",
            "4",
            "--newline",
            "--progress",
            "--progress-template",
            "download:PIKU_PROGRESS:%(progress.{status,downloaded_bytes,total_bytes,total_bytes_estimate})j",
            "-o",
        ]));
        args.extend([
            path_string(&temp.join("media.%(ext)s")),
            "--".into(),
            record.source.url.clone(),
        ]);
        if let Err(error) = process::run(
            &exe,
            &args,
            &task.cancel,
            Duration::from_secs(24 * 3600),
            Some(progress),
        )
        .await
        {
            cancelled(&task.cancel)?;
            if output::file_size_limit(temp).is_some() {
                return Err(format!("{error}；{}", output::FAT32_LIMIT_MESSAGE));
            }
            return Err(error);
        }
        cancelled(&task.cancel)?;
        Ok(temp.join(format!("media.{extension}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats_group_by_height_fps_and_prefer_mp4() {
        let info = json!({"formats":[{"format_id":"1","height":720,"fps":30,"vcodec":"vp9","acodec":"none","ext":"webm","url":"https://example.test"},{"format_id":"2","height":720,"fps":30,"vcodec":"h264","acodec":"none","ext":"mp4","url":"https://example.test"},{"format_id":"3","height":1080,"vcodec":"h264","has_drm":true,"url":"https://example.test"}]});
        let formats = external_formats(&info);
        assert_eq!(formats.len(), 1);
        assert_eq!(formats[0]["id"], "2");
    }
    #[test]
    fn rejects_live_and_invalid_format_ids() {
        assert!(external_entries(&json!({"is_live":true})).is_err());
        assert!(external_formats(&json!({"formats":[{"format_id":"1;anything","height":720,"url":"https://example.test"}]})).is_empty());
    }
    #[test]
    fn external_heights_use_the_short_side_for_vertical_videos() {
        let info = json!({"formats":[{"format_id":"v","width":1080,"height":1920,"vcodec":"h264","acodec":"none","ext":"mp4","url":"https://example.test"}]});
        let formats = external_formats(&info);
        assert_eq!(formats[0]["height"], 1080);
        assert_eq!(formats[0]["label"], "1920p");
    }

    #[test]
    fn an_empty_format_is_not_an_audio_track() {
        for invalid in [
            json!({}),
            json!({"acodec":"aac"}),
            json!({"url":"u","acodec":"none"}),
            json!({"url":"u","acodec":"iamf.1"}),
            json!({"url":"u","acodec":"aac","has_drm":true}),
        ] {
            assert!(external_entries(&json!({"formats":[invalid]})).is_err());
        }
    }

    #[test]
    fn audio_metadata_is_enough_when_the_codec_is_missing() {
        let info = json!({"formats":[
            {"format_id":"a","vcodec":"none","url":"u","audio_channels":2},
            {"format_id":"v","height":720,"url":"u","abr":96.5}
        ]});
        let entries = external_entries(&info).unwrap();
        assert_eq!(entries[0]["audio"], true);
        assert_eq!(entries[0]["video"][0]["hasAudio"], true);
        assert!(has_audio(&json!({"asr":44100,"url":"u"})));
        assert!(!has_audio(&json!({"abr":0,"url":"u"})));
        assert!(!has_audio(&json!({"abr":128,"url":"u","acodec":"none"})));
    }

    #[test]
    fn audio_only_after_live_entry_keeps_the_playlist_index() {
        let audio = json!({"url":"https://example.test/audio","acodec":"aac","vcodec":"none"});
        let info = json!({"entries":[
            {"is_live":true,"formats":[audio]}, {"title":"audio","formats":[audio]}
        ]});
        let entries = external_entries(&info).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["index"], 2);
        assert_eq!(entries[0]["audio"], true);
        assert_eq!(entries[0]["video"], json!([]));
    }

    #[test]
    fn changed_accounts_reject_only_their_own_late_session_results() {
        let d = tempfile::tempdir().unwrap();
        let b = Backend::new(d.path().to_owned(), Arc::new(crate::host::HeadlessHost)).unwrap();
        let make = |link, mode: &str| ExternalRecord {
            source: links::source(link).unwrap(),
            access: mode.into(),
            created: Instant::now(),
            entries: vec![json!({"cid":"1","video":[],"audio":true})].into(),
        };
        let session = make("https://x.com/s/status/1", "session");
        let public = make("https://x.com/s/status/1", "public");
        let other = make("https://youtu.be/jNQXAC9IVRw", "session");
        b.cache_external("old".into(), session.clone(), 0).unwrap();
        let saved = b.external_record("old").unwrap();
        assert!(Arc::ptr_eq(&saved.entries, &session.entries));
        b.clear_cookie("x").unwrap();
        assert!(b.external_record("old").is_none());
        assert!(b.cache_external("old".into(), session, 0).is_err());
        assert!(b.cache_external("public".into(), public, 0).is_ok());
        assert!(b.cache_external("youtube".into(), other, 0).is_ok());
        assert_eq!(saved.formats(&json!("1")).unwrap()["audio"], true);
    }
}
