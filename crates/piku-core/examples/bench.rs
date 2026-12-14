//! 本地基准：队列保持暂停，不发出网络请求。运行 cargo run --release -p piku-core --example bench
use piku_core::{host::HeadlessHost, Backend};
use serde_json::json;
use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

fn measure(label: &str, mut work: impl FnMut() -> Duration) {
    work();
    let mut times: Vec<_> = (0..11).map(|_| work()).collect();
    times.sort_unstable();
    println!(
        "{label}: {:.3} ms (median of 11)",
        times[times.len() / 2].as_secs_f64() * 1000.0
    );
}

fn main() {
    let input = (0..100)
        .map(|i| match i % 5 {
            0 => format!("BV{i:010}"),
            1 => format!("av{i}"),
            2 => format!("https://x.com/user/status/{i}"),
            3 => format!("https://youtu.be/{i:011}"),
            _ => format!("https://b23.tv/example{i}"),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let dir = tempfile::tempdir().unwrap();
    let make_backend =
        || Arc::new(Backend::new(dir.path().to_owned(), Arc::new(HeadlessHost)).unwrap());
    measure("enqueue 100", || {
        let backend = make_backend();
        let settings = json!({"folder":dir.path()});
        let start = Instant::now();
        let report = backend.add_batch(black_box(&input), settings).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(report["added"].as_array().unwrap().len(), 100);
        elapsed
    });

    let backend = make_backend();
    let items = (0..300).map(|id| json!({
        "taskId": id.to_string(), "title": format!("测试视频 {id}"), "kind":"video", "format":"mp4",
        "file":dir.path().join(format!("{id}.mp4")), "date":1700000000000u64,
        "video":{"width":1920,"height":1080,"fps":59.94,"codec":"h264"}
    })).collect();
    backend
        .write("history", &serde_json::Value::Array(items))
        .unwrap();
    measure("append history (300)", || {
        let entry = json!({"taskId":"new","title":"测试","kind":"video","format":"mp4","file":dir.path().join("new.mp4")});
        let start = Instant::now();
        backend.history_add(black_box(entry)).unwrap();
        start.elapsed()
    });
    assert_eq!(
        backend.read("history", json!([])).as_array().unwrap().len(),
        300
    );
}
