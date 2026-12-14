//! 可选的离线集成测试。PIKU_TEST_TOOLS 指向与 runtime.rs 一致的 Windows 组件目录。
//! 生成两秒样片，所有媒体请求均由本机 HTTP 服务响应。
#![cfg(windows)]

use piku_core::{links::Source, media::ExternalRecord, Backend, DesktopHost};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Notify,
    task::JoinHandle,
};

fn ffmpeg(exe: &Path, args: &[&str]) {
    let output = Command::new(exe)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-xerror"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn decode(exe: &Path, file: &Path, video: bool) {
    let mut args = vec!["-i", file.to_str().unwrap(), "-map", "0:a:0"];
    if video {
        args.extend(["-map", "0:v:0"]);
    }
    args.extend(["-f", "null", "-"]);
    ffmpeg(exe, &args);
}

async fn serve(
    video: Vec<u8>,
    audio: Vec<u8>,
    combined: Vec<u8>,
    stall: Arc<Notify>,
) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0; 4096];
            let n = socket.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..n]);
            let data = match request.split_whitespace().nth(1) {
                Some("/video") => &video,
                Some("/audio") => &audio,
                Some("/clip.mp4") => &combined,
                Some("/stall") => {
                    stall.notify_one();
                    let _ = socket.read(&mut [0; 1]).await;
                    continue;
                }
                _ => {
                    let _=socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    continue;
                }
            };
            let headers=format!("HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",data.len());
            if socket.write_all(headers.as_bytes()).await.is_ok() && !request.starts_with("HEAD ") {
                let _ = socket.write_all(data).await;
            }
        }
    });
    (origin, handle)
}

#[derive(Default)]
struct TestHost {
    transferred: AtomicU64,
}

impl DesktopHost for TestHost {
    fn emit(&self, event: &str, payload: Value) {
        if event == "progress"
            && payload["label"] == "正在下载"
            && payload["received"] == payload["total"]
        {
            if let Some(bytes) = payload["received"].as_u64().filter(|n| *n > 0) {
                self.transferred.store(bytes, Ordering::Relaxed);
            }
        }
    }
}

async fn backend(dir: &Path, host: Arc<TestHost>) -> Arc<Backend> {
    let tools = PathBuf::from(std::env::var_os("PIKU_TEST_TOOLS").expect("缺少 PIKU_TEST_TOOLS"));
    let core = Backend::new(dir.join("profile"), host).unwrap();
    for name in ["ffmpeg.exe", "yt-dlp.exe", "qjs.exe"] {
        let target = core.runtime.path(name);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(tools.join(name), target).unwrap();
    }
    assert_eq!(
        core.runtime.status().await["installed"],
        true,
        "组件版本不符"
    );
    Arc::new(core)
}

fn cache(core: &Backend, origin: &str, video: &str) {
    let data = json!({"dash":{
        "video":[{"id":80,"codecid":7,"baseUrl":format!("{origin}/{video}")}],
        "audio":[{"bandwidth":128000,"baseUrl":format!("{origin}/audio")}]
    }});
    core.play_cache
        .lock()
        .insert("BVlocal:1:80".into(), (Instant::now(), Arc::new(data)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "需 PIKU_TEST_TOOLS 提供已校验的下载组件"]
async fn local_media_roundtrip() {
    let root = tempfile::tempdir().unwrap();
    let host = Arc::new(TestHost::default());
    let core = backend(root.path(), host.clone()).await;
    let exe = core.runtime.path("ffmpeg.exe");
    let video = root.path().join("video.mp4");
    let audio = root.path().join("audio.m4a");
    let folder = root.path().join("媒体 测试");
    ffmpeg(
        &exe,
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            video.to_str().unwrap(),
        ],
    );
    ffmpeg(
        &exe,
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:a",
            "aac",
            audio.to_str().unwrap(),
        ],
    );
    let combined = root.path().join("clip.mp4");
    ffmpeg(
        &exe,
        &[
            "-i",
            video.to_str().unwrap(),
            "-i",
            audio.to_str().unwrap(),
            "-c",
            "copy",
            combined.to_str().unwrap(),
        ],
    );
    let clip_size = fs::metadata(&combined).unwrap().len();
    let stall = Arc::new(Notify::new());
    let (origin, server) = serve(
        fs::read(video).unwrap(),
        fs::read(audio).unwrap(),
        fs::read(combined).unwrap(),
        stall.clone(),
    )
    .await;
    let request = |kind: &str, format: &str| {
        json!({
            "folder":folder,"bvid":"BVlocal","cid":1,"qn":80,"title":"本机样片","kind":kind,"audioFormat":format
        })
    };
    for (kind, format) in [("video", "mp4"), ("audio", "m4a"), ("audio", "mp3")] {
        cache(&core, &origin, "video");
        let saved = core.single(request(kind, format)).await.unwrap();
        let file = folder.join(format!("本机样片.{format}"));
        assert_eq!(saved["file"], json!(file));
        if kind == "video" {
            assert_eq!(saved["video"]["width"], 320);
            assert_eq!(saved["video"]["height"], 180);
            assert_eq!(saved["video"]["codec"], "h264");
        }
        decode(&exe, &file, kind == "video");
    }

    // 仅在测试内注入已解析的本地资源，不修改产品的 URL 解析范围。
    core.parsed.lock().insert(
        "external:sample".into(),
        ExternalRecord {
            source: Source {
                platform: "youtube".into(),
                key: "sample".into(),
                url: format!("{origin}/clip.mp4"),
            },
            created: Instant::now(),
            access: "public".into(),
            entries: vec![
                json!({"cid":1,"index":1,"audio":true,"video":[{"id":"mp4","hasAudio":true}]}),
            ]
            .into(),
        },
    );
    for (kind, format) in [("video", "mp4"), ("audio", "m4a"), ("audio", "mp3")] {
        host.transferred.store(0, Ordering::Relaxed);
        let external = core
            .single(json!({
                "folder":folder, "bvid":"external:sample", "cid":1, "qn":"mp4",
                "title":"外部样片", "kind":kind, "audioFormat":format
            }))
            .await
            .unwrap_or_else(|error| panic!("external {format}: {error}"));
        assert_eq!(host.transferred.load(Ordering::Relaxed), clip_size);
        let file = folder.join(format!("外部样片.{format}"));
        assert_eq!(external["file"], json!(file));
        decode(&exe, &file, kind == "video");
    }

    let mut duplicate = request("video", "mp4");
    assert!(core
        .single(duplicate.clone())
        .await
        .unwrap_err()
        .contains("同名"));
    cache(&core, &origin, "stall");
    duplicate["title"] = json!("取消测试");
    let running = tokio::spawn({
        let core = core.clone();
        async move { core.single(duplicate).await }
    });
    tokio::time::timeout(Duration::from_secs(10), stall.notified())
        .await
        .unwrap();
    assert_eq!(core.cancel(None).await.unwrap()["cancelled"], true);
    assert_eq!(running.await.unwrap().unwrap_err(), "下载已取消");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 6);
    assert_eq!(
        core.read("history", Value::Null).as_array().unwrap().len(),
        6
    );
    assert!(!core.queue.lock().has_work());
    core.shutdown().await;
    server.abort();
}
