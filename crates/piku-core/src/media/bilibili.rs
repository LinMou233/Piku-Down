use super::transfer::{accumulate_transfer, file_len, stream_results, transfer};
use super::{cancelled, number, path_string, strings};
use crate::{
    backend::{text, Backend},
    links, output,
    process::{self, Progress},
    queue::Task,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn audio_args(extension: &str, copy: bool) -> Vec<String> {
    if extension == "mp3" {
        strings(&["-vn", "-c:a", "libmp3lame", "-b:a", "320k"])
    } else if copy {
        strings(&["-vn", "-c:a", "copy"])
    } else {
        strings(&["-vn", "-c:a", "aac", "-b:a", "192k"])
    }
}
fn stream_urls(stream: &Value) -> Vec<String> {
    let mut urls = vec![];
    for key in ["baseUrl", "base_url", "url"] {
        if let Some(url) = stream[key].as_str() {
            urls.push(url.to_owned());
            break;
        }
    }
    if let Some(backup) = stream
        .get("backupUrl")
        .or_else(|| stream.get("backup_url"))
        .and_then(Value::as_array)
    {
        urls.extend(backup.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    urls
}
fn frame_rate(stream: &Value) -> f64 {
    links::fps(&stream["frameRate"]).max(links::fps(&stream["frame_rate"]))
}

fn compare_streams((a, fps_a): (&Value, f64), (b, fps_b): (&Value, f64)) -> std::cmp::Ordering {
    fps_a
        .total_cmp(&fps_b)
        .then_with(|| (a["codecid"] == 7).cmp(&(b["codecid"] == 7)))
        .then_with(|| number(&a["bandwidth"]).cmp(&number(&b["bandwidth"])))
}

fn best_video(streams: &[Value], qn: u64) -> Option<&Value> {
    streams
        .iter()
        .filter(|s| number(&s["id"]) == qn)
        .max_by(|a, b| compare_streams((a, frame_rate(a)), (b, frame_rate(b))))
}

async fn choose_video<'a>(
    streams: &'a [Value],
    qn: u64,
    ffmpeg: &Path,
    cancel: &CancellationToken,
    progress: &Progress,
) -> Result<&'a Value, String> {
    cancelled(cancel)?;
    let candidates: Vec<_> = streams
        .iter()
        .filter(|s| number(&s["id"]) == qn)
        .take(8)
        .collect();
    match candidates.as_slice() {
        [] => return Err("所选画质不可用".into()),
        [only] => return Ok(only),
        _ => (),
    }
    // 仅在有多个候选时探测帧率。生成的文件仍会在发布前本地检测。
    progress("正在检测原始视频帧率".into(), 0, 0);
    let measured =
        futures_util::future::join_all(candidates.into_iter().map(|stream| async move {
            let url = stream_urls(stream)
                .into_iter()
                .filter(|url| process::remote_protocols(url).is_some())
                .min_by_key(|url| !url.starts_with("https://"));
            let measurement = match url {
                Some(url) => process::inspect_remote(ffmpeg, &url, cancel).await.ok(),
                None => None,
            };
            let fps = measurement
                .and_then(|info| info["fps"].as_f64())
                .filter(|n| *n > 0.0)
                .unwrap_or_else(|| frame_rate(stream));
            (stream, fps)
        }))
        .await;
    cancelled(cancel)?;
    measured
        .into_iter()
        .max_by(|a, b| compare_streams(*a, *b))
        .map(|(stream, _)| stream)
        .ok_or_else(|| "没有可用视频流".into())
}

/// B站画质档位对应的高度，供批次画质上限比较。未列出的档位改用DASH流的短边（竖屏按短边）；
/// 仍无法确定时返回None（界面收到null），批次会把它视为超过上限。
fn quality_height(qn: u64, stream: Option<&Value>) -> Option<u64> {
    let known = match qn {
        6 => Some(240),
        16 => Some(360),
        32 => Some(480),
        64 | 74 => Some(720),
        80 | 112 | 116 => Some(1080),
        // 4K、HDR真彩、杜比视界
        120 | 125 | 126 => Some(2160),
        127 => Some(4320),
        _ => None,
    };
    known.or_else(|| {
        let stream = stream?;
        let (width, height) = (number(&stream["width"]), number(&stream["height"]));
        (width > 0 && height > 0).then(|| width.min(height))
    })
}

impl Backend {
    pub(super) async fn parse_bili(
        &self,
        mut source: links::Source,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        if url::Url::parse(&source.url)
            .ok()
            .is_some_and(|u| u.host_str() == Some("b23.tv"))
        {
            // short_links只在b23.tv内部跟随重定向；跳出b23.tv时停下，只读Location，不请求B站页面。
            let request = self
                .short_links
                .head(&source.url)
                .header("Referer", "https://www.bilibili.com/")
                .timeout(Duration::from_secs(15));
            let response = tokio::select! {
                r = request.send() => r.map_err(|_| "短链接展开失败")?,
                _ = cancel.cancelled() => return Err("下载已取消".into()),
            };
            let expanded = if response.status().is_redirection() {
                response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|location| links::short_link_target(response.url(), location))
                    .ok_or("短链接没有指向B站视频")?
            } else if response.status().is_success() {
                response.url().clone()
            } else {
                return Err(format!("短链接展开失败：{}", response.status().as_u16()));
            };
            source = links::source(expanded.as_str())?;
            // 展开后仍是b23.tv（key为短链接本身）或不是视频页时都不接受。
            if source.platform != "bilibili" || !source.key.starts_with("bili:") {
                return Err("短链接没有指向B站视频".into());
            }
        }
        let id = source
            .key
            .strip_prefix("bili:")
            .ok_or("无效的B站视频链接")?;
        let mut url = url::Url::parse("https://api.bilibili.com/x/web-interface/view").unwrap();
        if let Some(aid) = id.strip_prefix("av") {
            url.query_pairs_mut().append_pair("aid", aid);
        } else {
            url.query_pairs_mut().append_pair("bvid", id);
        }
        let info = self.api(url.as_str(), cancel).await?;
        let pages = info["pages"]
            .as_array()
            .filter(|pages| !pages.is_empty())
            .ok_or("视频没有可用分P")?
            .iter()
            .map(|p| json!({"cid":p["cid"], "page":p["page"], "part":p["part"]}))
            .collect::<Vec<_>>();
        Ok(json!({
            "bvid":info["bvid"], "title":info["title"], "owner":info["owner"]["name"],
            "cover":info["pic"], "duration":info["duration"], "pages":pages
        }))
    }

    pub(super) async fn bili_formats(
        &self,
        bvid: &str,
        cid: &Value,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        let data = self.shared_play(bvid, cid, 127, cancel).await?;
        let accepted = data["accept_quality"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut responses = vec![&data];
        let mut extras = Vec::new();
        if data["dash"].is_null() {
            for qn in [120, 116, 74] {
                if accepted.iter().any(|id| number(id) == qn) {
                    if let Ok(extra) = self.shared_play(bvid, cid, qn, cancel).await {
                        extras.push(extra);
                    }
                    cancelled(cancel)?;
                }
            }
        }
        responses.extend(&extras);
        let video = accepted
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let qn = number(id);
                let selected = responses
                    .iter()
                    .filter_map(|response| best_video(response["dash"]["video"].as_array()?, qn))
                    .max_by(|a, b| compare_streams((a, frame_rate(a)), (b, frame_rate(b))));
                let available =
                    selected.is_some() || (data["dash"].is_null() && data["quality"] == *id);
                json!({
                    "id":id, "label":data["accept_description"][index], "available":available,
                    "fps":selected.map(frame_rate).unwrap_or_default(),
                    "height":quality_height(qn,selected)
                })
            })
            .collect::<Vec<_>>();
        let audio = data["dash"]["audio"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
            || data["durl"].as_array().is_some_and(|a| !a.is_empty());
        Ok(json!({"video":video,"audio":audio}))
    }

    pub(super) async fn download_bili(
        &self,
        opts: &Value,
        task: &Task,
        temp: &Path,
        ffmpeg: &Path,
        extension: &str,
        progress: Progress,
    ) -> Result<PathBuf, String> {
        let audio = opts["kind"] == "audio";
        let client = self.bili_client();
        let data = self
            .shared_play(
                text(opts, "bvid"),
                &opts["cid"],
                if audio { 80 } else { number(&opts["qn"]) },
                &task.cancel,
            )
            .await?;
        let sound = data["dash"]["audio"]
            .as_array()
            .into_iter()
            .flatten()
            .max_by_key(|s| number(&s["bandwidth"]));
        let mut args = strings(&["-hide_banner", "-loglevel", "error"]);
        if let Some(sound) = sound.filter(|_| audio) {
            transfer(
                &client,
                &stream_urls(sound),
                &temp.join("audio"),
                &task.cancel,
                progress.clone(),
            )
            .await?;
            args.extend(["-i".into(), path_string(&temp.join("audio"))]);
            args.extend(audio_args(extension, true));
        } else if !audio && !data["dash"].is_null() {
            let streams = data["dash"]["video"]
                .as_array()
                .ok_or("没有可下载的视频流")?;
            let video = choose_video(
                streams,
                number(&opts["qn"]),
                ffmpeg,
                &task.cancel,
                &progress,
            )
            .await?;
            let sums = Arc::new(Mutex::new([(0u64, 0u64); 2]));
            let has_audio = sound.is_some();
            let aggregate = |index: usize| -> Progress {
                let sums = sums.clone();
                let report = progress.clone();
                Arc::new(move |_, received, total| {
                    let values = {
                        let mut values = sums.lock();
                        accumulate_transfer(&mut values[index], received, total);
                        *values
                    };
                    report(
                        "正在下载音视频".into(),
                        values[0].0.saturating_add(values[1].0),
                        if values[0].1 > 0 && (!has_audio || values[1].1 > 0) {
                            values[0].1.saturating_add(values[1].1)
                        } else {
                            0
                        },
                    );
                })
            };
            let group = task.cancel.child_token();
            let video_path = temp.join("video");
            let audio_path = temp.join("audio");
            let video_urls = stream_urls(video);
            let video_transfer = async {
                let result =
                    transfer(&client, &video_urls, &video_path, &group, aggregate(0)).await;
                if result.is_err() {
                    group.cancel();
                }
                result
            };
            let audio_transfer = async {
                if let Some(sound) = sound {
                    let result = transfer(
                        &client,
                        &stream_urls(sound),
                        &audio_path,
                        &group,
                        aggregate(1),
                    )
                    .await;
                    if result.is_err() {
                        group.cancel();
                    }
                    result
                } else {
                    Ok(())
                }
            };
            let (video_result, audio_result) = tokio::join!(video_transfer, audio_transfer);
            stream_results(video_result, audio_result)?;
            let merged = file_len(&video_path).await + file_len(&audio_path).await;
            if output::file_size_limit(temp).is_some_and(|limit| merged > limit) {
                return Err(output::FAT32_LIMIT_MESSAGE.into());
            }
            args.extend(["-i".into(), path_string(&video_path)]);
            if sound.is_some() {
                args.extend(["-i".into(), path_string(&audio_path)]);
            }
            args.extend(strings(&["-c", "copy"]));
            // HEVC以hvc1标记写入MP4，系统播放器与QuickTime类播放器识别更好。
            if number(&video["codecid"]) == 12 {
                args.extend(strings(&["-tag:v", "hvc1"]));
            }
        } else {
            let segments = data["durl"]
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or("所选格式不可用")?;
            if !audio && number(&data["quality"]) != number(&opts["qn"]) {
                return Err("所选画质不可用".into());
            }
            let mut list = String::new();
            let mut merged = 0;
            let limit = output::file_size_limit(temp);
            for (index, segment) in segments.iter().enumerate() {
                transfer(
                    &client,
                    &stream_urls(segment),
                    &temp.join(format!("seg{index}")),
                    &task.cancel,
                    progress.clone(),
                )
                .await?;
                list.push_str(&format!("file 'seg{index}'\n"));
                if let Some(max) = limit {
                    merged += file_len(&temp.join(format!("seg{index}"))).await;
                    if merged > max {
                        return Err(output::FAT32_LIMIT_MESSAGE.into());
                    }
                }
            }
            tokio::fs::write(temp.join("list.txt"), list)
                .await
                .map_err(|_| "无法保存分段清单")?;
            args.extend(strings(&["-f", "concat", "-safe", "0", "-i"]));
            args.push(path_string(&temp.join("list.txt")));
            args.extend(if audio {
                audio_args(extension, false)
            } else {
                strings(&["-c", "copy"])
            });
        }
        cancelled(&task.cancel)?;
        progress(
            if audio {
                "正在处理音频"
            } else {
                "正在合并音视频"
            }
            .into(),
            0,
            0,
        );
        let file = temp.join(format!("output.{extension}"));
        args.extend(["-n".into(), path_string(&file)]);
        process::run(
            ffmpeg,
            &args,
            &task.cancel,
            Duration::from_secs(24 * 3600),
            None,
        )
        .await?;
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quality_heights_cover_4k_8k_and_dolby() {
        assert_eq!(quality_height(80, None), Some(1080));
        assert_eq!(quality_height(120, None), Some(2160));
        assert_eq!(quality_height(126, None), Some(2160));
        assert_eq!(quality_height(127, None), Some(4320));
        // 未列出的档位按DASH流短边判断，竖屏不会被当成1920p。
        let portrait = json!({"width":1080,"height":1920});
        assert_eq!(quality_height(129, Some(&portrait)), Some(1080));
        assert_eq!(quality_height(129, None), None);
    }
    #[test]
    fn chooses_high_fps_and_audio_encoding() {
        let streams = vec![
            json!({"id":80,"frameRate":"30","bandwidth":900}),
            json!({"id":80,"frameRate":"60000/1001","bandwidth":500}),
        ];
        assert_eq!(best_video(&streams, 80).unwrap()["bandwidth"], 500);
        assert!(audio_args("mp3", true).contains(&"libmp3lame".into()));
        assert!(audio_args("m4a", true).contains(&"copy".into()));
    }

    #[tokio::test]
    async fn single_candidate_does_not_start_a_remote_probe() {
        let list = [json!({"id":80,"baseUrl":"https://example.test/stream","codecid":7})];
        let progress: Progress = Arc::new(|_, _, _| panic!("unique stream must not be probed"));
        let token = CancellationToken::new();
        let video = choose_video(&list, 80, Path::new("unused"), &token, &progress)
            .await
            .unwrap();
        assert!(std::ptr::eq(video, &list[0]));
        token.cancel();
        assert_eq!(
            choose_video(&list, 80, Path::new("unused"), &token, &progress)
                .await
                .unwrap_err(),
            "下载已取消"
        );
    }
    #[tokio::test]
    async fn multiple_candidates_rank_by_fps_then_codec_then_bitrate() {
        let list = [
            json!({"id":80,"frame_rate":"30","codecid":7,"bandwidth":900}),
            json!({"id":80,"frameRate":"60","codecid":12,"bandwidth":700}),
            json!({"id":80,"frameRate":"60","codecid":7,"bandwidth":500}),
            json!({"id":80,"frameRate":"60","codecid":7,"bandwidth":600}),
        ];
        let progress: Progress = Arc::new(|_, _, _| {});
        let video = choose_video(
            &list,
            80,
            Path::new("unused"),
            &CancellationToken::new(),
            &progress,
        )
        .await
        .unwrap();
        assert_eq!(video["bandwidth"], 600);
    }
}
