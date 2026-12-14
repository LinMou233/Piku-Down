use super::cancelled;
use crate::{output, process::Progress};
use reqwest::{header::CONTENT_RANGE, Response, StatusCode};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio_util::sync::CancellationToken;

pub(super) async fn transfer(
    client: &reqwest::Client,
    urls: &[String],
    file: &Path,
    cancel: &CancellationToken,
    progress: Progress,
) -> Result<(), String> {
    transfer_with_stall(
        client,
        urls,
        file,
        cancel,
        progress,
        Duration::from_secs(15),
    )
    .await
}
pub(super) async fn file_len(path: &Path) -> u64 {
    tokio::fs::metadata(path)
        .await
        .map(|m| m.len())
        .unwrap_or(0)
}
pub(super) fn stream_results(
    video: Result<(), String>,
    audio: Result<(), String>,
) -> Result<(), String> {
    match (video, audio) {
        (Err(video), Err(audio)) if video == "下载已取消" && audio != "下载已取消" => {
            Err(audio)
        }
        (Err(error), _) | (_, Err(error)) => Err(error),
        _ => Ok(()),
    }
}
pub(super) fn accumulate_transfer(previous: &mut (u64, u64), received: u64, total: u64) {
    if total > 0 && received == total {
        *previous = (received, total);
        return;
    }
    previous.0 = previous.0.max(received);
    if previous.1 > 0 || total > 0 {
        previous.1 = previous.1.max(total).max(previous.0);
    }
}

// 只对源端错误切换线路。换源无法解决写盘、文件大小或取消问题。
enum Failure {
    Source(String),
    Local(&'static str),
}

fn response_size(response: &Response) -> Result<u64, Failure> {
    let status = response.status();
    let length = response.content_length();
    if status == StatusCode::OK && !response.headers().contains_key(CONTENT_RANGE) {
        return Ok(length.unwrap_or(0));
    }
    if status == StatusCode::PARTIAL_CONTENT || status == StatusCode::OK {
        // 未发送 Range。部分 CDN 会对整段响应也返回 206，此时必须从 0 覆盖到最后一字节。
        let full = response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("bytes 0-"))
            .and_then(|range| range.split_once('/'))
            .and_then(|(end, total)| {
                let end = end.parse::<u64>().ok()?;
                let total = total.parse::<u64>().ok()?;
                (end.checked_add(1) == Some(total) && length.is_none_or(|n| n == total))
                    .then_some(total)
            });
        return full.ok_or_else(|| Failure::Source("媒体源返回不完整文件".into()));
    }
    Err(Failure::Source(format!("媒体源返回{}", status.as_u16())))
}

async fn receive(
    mut response: Response,
    file: &Path,
    cancel: &CancellationToken,
    progress: &Progress,
    stall: Duration,
    limit: Option<u64>,
) -> Result<(), Failure> {
    let total = response_size(&response)?;
    if limit.is_some_and(|max| total > max) {
        return Err(Failure::Local(output::FAT32_LIMIT_MESSAGE));
    }
    let output = tokio::fs::File::create_new(file)
        .await
        .map_err(|_| Failure::Local("无法创建媒体暂存文件"))?;
    let mut writer = BufWriter::with_capacity(1024 * 1024, output);
    let mut received = 0;
    let mut last_report = None::<Instant>;
    let result = async {
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Failure::Local("下载已取消")),
                result = tokio::time::timeout(stall, response.chunk()) =>
                    result.map_err(|_| Failure::Source("媒体源无数据超时".into()))?
                          .map_err(|_| Failure::Source("媒体源传输中断".into()))?,
            };
            let Some(chunk) = chunk else { break };
            received += chunk.len() as u64;
            if limit.is_some_and(|max| received > max) {
                return Err(Failure::Local(output::FAT32_LIMIT_MESSAGE));
            }
            writer
                .write_all(&chunk)
                .await
                .map_err(|_| Failure::Local("媒体保存失败，请检查磁盘空间"))?;
            // 在进入队列锁之前限频。首个数据块和最终字节数仍会立即报告。
            if received != total
                && last_report.is_none_or(|at| at.elapsed() >= Duration::from_millis(100))
            {
                progress("正在下载".into(), received, total);
                last_report = Some(Instant::now());
            }
        }
        if received == 0 || (total != 0 && received != total) {
            return Err(Failure::Source("媒体源返回不完整文件".into()));
        }
        writer
            .flush()
            .await
            .map_err(|_| Failure::Local("媒体写入失败"))?;
        if cancel.is_cancelled() {
            return Err(Failure::Local("下载已取消"));
        }
        progress("正在下载".into(), received, received);
        Ok(())
    }
    .await;
    if result.is_err() {
        // 等待已提交的磁盘写入，丢弃剩余缓冲，再让备用源创建同名文件。
        drop(writer.into_inner().into_std().await);
        if let Err(e) = tokio::fs::remove_file(file).await {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(Failure::Local("无法清理媒体暂存文件"));
            }
        }
    }
    result
}

async fn transfer_with_stall(
    client: &reqwest::Client,
    urls: &[String],
    file: &Path,
    cancel: &CancellationToken,
    progress: Progress,
    stall: Duration,
) -> Result<(), String> {
    cancelled(cancel)?;
    let limit = file.parent().and_then(output::file_size_limit);
    let mut last = "没有可用的媒体源".to_owned();
    for url in urls {
        cancelled(cancel)?;
        let Ok(parsed) = url::Url::parse(url) else {
            continue;
        };
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            continue;
        }
        progress("正在下载".into(), 0, 0);
        let request = client
            .get(parsed)
            .header("Referer", "https://www.bilibili.com/");
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("下载已取消".into()),
            result = tokio::time::timeout(stall, request.send()) => result,
        };
        match response {
            Err(_) => last = "媒体源无响应".into(),
            Ok(Err(_)) => last = "媒体源连接失败".into(),
            Ok(Ok(response)) => {
                match receive(response, file, cancel, &progress, stall, limit).await {
                    Ok(()) => return Ok(()),
                    Err(Failure::Local(message)) => return Err(message.into()),
                    Err(Failure::Source(message)) => last = message,
                }
            }
        }
    }
    cancelled(cancel)?;
    Err(last)
}

#[cfg(test)]
mod tests;
