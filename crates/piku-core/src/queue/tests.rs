use super::worker::{final_state, join_warnings, pick_format};
use super::*;
use crate::host::HeadlessHost;
fn backend() -> (tempfile::TempDir, Arc<Backend>) {
    let dir = tempfile::tempdir().unwrap();
    let b = Arc::new(Backend::new(dir.path().to_owned(), Arc::new(HeadlessHost)).unwrap());
    (dir, b)
}
#[test]
fn duplicate_aliases_and_invalid_lines() {
    let (dir, b) = backend();
    let r=b.add_batch("https://youtu.be/jNQXAC9IVRw\nhttps://www.youtube.com/watch?v=jNQXAC9IVRw\nhttps://evil.test",json!({"folder":dir.path()})).unwrap();
    assert_eq!(r["added"].as_array().unwrap().len(), 1);
    assert_eq!(r["duplicates"].as_array().unwrap().len(), 1);
    assert_eq!(r["invalid"].as_array().unwrap().len(), 1);
    assert_eq!(b.queue.lock().running, 0);
}
#[test]
fn failure_and_cancel_can_resubmit_completed_cannot() {
    for state in ["failed", "cancelled", "completed"] {
        let (dir, b) = backend();
        let settings = json!({"folder":dir.path()});
        let first = b.add_batch("BV17x411w7KC", settings.clone()).unwrap();
        let id = first["added"][0].as_str().unwrap();
        b.queue.lock().jobs.get_mut(id).unwrap().view.state = state.into();
        let second = b.add_batch("BV17x411w7KC", settings).unwrap();
        assert_eq!(
            second["added"].as_array().unwrap().len(),
            if state == "completed" { 0 } else { 1 }
        );
    }
}
#[test]
fn paused_batch_does_not_block_single_and_global_limit() {
    let (dir, b) = backend();
    b.add_batch(
        "BV17x411w7KC\nhttps://youtu.be/jNQXAC9IVRw",
        json!({"folder":dir.path()}),
    )
    .unwrap();
    let id = b.queue_single(json!({"folder":dir.path()})).unwrap().0;
    assert_eq!(b.queue.lock().dispatchable(), vec![id]);
    let mut q = b.queue.lock();
    q.paused = false;
    q.concurrency = 3;
    q.running = 1;
    assert_eq!(q.dispatchable().len(), 2);
    q.concurrency = 1;
    assert!(q.dispatchable().is_empty());
}
#[tokio::test]
async fn cancelling_queued_task_does_not_touch_other_job() {
    let (dir, b) = backend();
    let r = b
        .add_batch(
            "BV17x411w7KC\nhttps://youtu.be/jNQXAC9IVRw",
            json!({"folder":dir.path()}),
        )
        .unwrap();
    let a = r["added"][0].as_str().unwrap();
    let other = r["added"][1].as_str().unwrap();
    assert_eq!(b.cancel(Some(a)).await.unwrap()["cancelled"], true);
    let q = b.queue.lock();
    assert_eq!(q.jobs[other].view.state, "queued");
    assert!(!q.jobs[other].task.cancel.is_cancelled());
}
#[test]
fn reserved_job_cannot_be_dispatched_twice() {
    let (dir, b) = backend();
    let result = b
        .add_batch("BV17x411w7KC", json!({"folder":dir.path()}))
        .unwrap();
    let id = result["added"][0].as_str().unwrap();
    let mut q = b.queue.lock();
    q.paused = false;
    q.concurrency = 3;
    assert_eq!(q.dispatchable(), vec![id]);
    q.jobs.get_mut(id).unwrap().started = true;
    q.running = 1;
    assert!(q.dispatchable().is_empty());
}
#[test]
fn three_progress_callbacks_keep_independent_state() {
    let (dir, b) = backend();
    let result = b
        .add_batch(
            "BV17x411w7KC\nhttps://youtu.be/jNQXAC9IVRw\nhttps://x.com/i/web/status/123",
            json!({"folder":dir.path()}),
        )
        .unwrap();
    let ids = result["added"].as_array().unwrap();
    for (index, id) in ids.iter().enumerate() {
        b.progress_for(id.as_str().unwrap())("正在下载".into(), (index as u64 + 1) * 10, 100);
    }
    let mut q = b.queue.lock();
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(
            q.jobs[id.as_str().unwrap()].view.received,
            (index as u64 + 1) * 10
        );
    }
    let id = ids[0].as_str().unwrap();
    q.jobs.get_mut(id).unwrap().view.state = "completed".into();
    drop(q);
    b.progress_for(id)("旧进度".into(), 99, 100);
    assert_eq!(b.queue.lock().jobs[id].view.received, 10);
}
#[tokio::test]
async fn late_cancel_waits_for_finishing_and_keeps_completed_state() {
    let (dir, b) = backend();
    let result = b
        .add_batch("BV17x411w7KC", json!({"folder":dir.path()}))
        .unwrap();
    let id = result["added"][0].as_str().unwrap().to_owned();
    {
        let mut q = b.queue.lock();
        let job = q.jobs.get_mut(&id).unwrap();
        job.started = true;
        job.finishing = true;
        job.view.state = "merging".into();
    }
    let pending = b.cancel(Some(&id));
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(Duration::from_millis(10), &mut pending)
            .await
            .is_err()
    );
    {
        let mut q = b.queue.lock();
        let job = q.jobs.get_mut(&id).unwrap();
        assert!(!job.task.cancel.is_cancelled());
        job.view.state = "completed".into();
        job.done.send_replace(Some(Ok(json!({"file":"saved"}))));
    }
    assert_eq!(pending.await.unwrap()["cancelled"], false);
    assert_eq!(b.queue.lock().jobs[&id].view.state, "completed");
}
fn mark(b: &Backend, id: &str, started: bool, finishing: bool, state: &str) {
    let mut q = b.queue.lock();
    let job = q.jobs.get_mut(id).unwrap();
    job.started = started;
    job.finishing = finishing;
    job.view.state = state.into();
    if started {
        q.running += 1;
    }
}
fn finish(b: &Backend, id: &str, state: &str, result: DownloadResult) {
    let mut q = b.queue.lock();
    let job = q.jobs.get_mut(id).unwrap();
    job.view.state = state.into();
    job.done.send_replace(Some(result));
}
#[tokio::test]
async fn cancelling_running_job_shows_cleanup_label_immediately() {
    let (dir, b) = backend();
    let r = b
        .add_batch("BV17x411w7KC", json!({"folder":dir.path()}))
        .unwrap();
    let id = r["added"][0].as_str().unwrap().to_owned();
    mark(&b, &id, true, false, "downloading");
    let pending = b.cancel(Some(&id));
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(Duration::from_millis(10), &mut pending)
            .await
            .is_err()
    );
    {
        let q = b.queue.lock();
        assert_eq!(q.jobs[&id].view.label, "正在取消并清理");
        assert!(q.jobs[&id].task.cancel.is_cancelled());
    }
    finish(&b, &id, "cancelled", Err("下载已取消".into()));
    assert_eq!(pending.await.unwrap()["cancelled"], true);
}
#[tokio::test]
async fn cancel_all_waits_for_mixed_single_and_batch_jobs_in_every_phase() {
    let (dir, b) = backend();
    let r = b
        .add_batch(
            "BV17x411w7KC\nhttps://youtu.be/jNQXAC9IVRw",
            json!({"folder":dir.path()}),
        )
        .unwrap();
    let queued = r["added"][0].as_str().unwrap().to_owned();
    let running = r["added"][1].as_str().unwrap().to_owned();
    let single = b.queue_single(json!({"folder":dir.path()})).unwrap().0;
    mark(&b, &running, true, false, "downloading");
    mark(&b, &single, true, true, "merging");
    let all = b.cancel_all(false);
    tokio::pin!(all);
    assert!(tokio::time::timeout(Duration::from_millis(10), &mut all)
        .await
        .is_err());
    {
        let q = b.queue.lock();
        assert_eq!(q.jobs[&queued].view.state, "cancelled");
        assert!(q.jobs[&running].task.cancel.is_cancelled());
        // 已进入收尾的任务不会被中止，等待其发布结果。
        assert!(!q.jobs[&single].task.cancel.is_cancelled());
    }
    finish(&b, &running, "cancelled", Err("下载已取消".into()));
    assert!(tokio::time::timeout(Duration::from_millis(10), &mut all)
        .await
        .is_err());
    finish(&b, &single, "completed", Ok(json!({"file":"saved"})));
    all.await.unwrap();
    let q = b.queue.lock();
    assert_eq!(q.jobs[&single].view.state, "completed");
    assert!(!q.has_work());
}
#[test]
fn lowering_concurrency_waits_for_running_jobs_across_sources() {
    let (dir, b) = backend();
    b.add_batch(
        "BV17x411w7KC\nhttps://youtu.be/jNQXAC9IVRw",
        json!({"folder":dir.path()}),
    )
    .unwrap();
    let single = b.queue_single(json!({"folder":dir.path()})).unwrap().0;
    let mut q = b.queue.lock();
    q.paused = false;
    q.concurrency = 1;
    q.running = 3;
    assert!(q.dispatchable().is_empty());
    q.running = 0;
    assert_eq!(q.dispatchable().len(), 1);
    q.concurrency = 3;
    q.paused = true;
    assert_eq!(q.dispatchable(), vec![single]);
}
#[test]
fn cleanup_problems_become_warnings_only_after_publishing() {
    assert_eq!(final_state(true, true, false, false), "completed");
    assert_eq!(final_state(false, true, true, false), "failed");
    assert_eq!(final_state(false, false, true, true), "cancelled");
    assert_eq!(final_state(false, false, false, true), "skipped");
    assert_eq!(final_state(false, false, false, false), "failed");
    assert_eq!(
        join_warnings(Some("历史保存失败".into()), Some("暂存清理失败".into())),
        "历史保存失败；暂存清理失败"
    );
    assert_eq!(join_warnings(None, None), "");
}
#[test]
fn single_jobs_take_the_next_free_slot_before_queued_batch_jobs() {
    let (dir, b) = backend();
    b.add_batch(
        "BV17x411w7KC\nhttps://youtu.be/jNQXAC9IVRw",
        json!({"folder":dir.path()}),
    )
    .unwrap();
    let single = b.queue_single(json!({"folder":dir.path()})).unwrap().0;
    let mut q = b.queue.lock();
    q.paused = false;
    q.concurrency = 1;
    assert_eq!(q.dispatchable(), vec![single.clone()]);
    q.concurrency = 2;
    let ids = q.dispatchable();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], single);
}
#[test]
fn quality_cap_uses_numeric_height_and_rejects_unknown_heights() {
    let formats = [
        json!({"id":127,"label":"8K 超高清","height":4320}),
        json!({"id":126,"label":"杜比视界","height":2160}),
        json!({"id":129,"label":"新档位","height":null}),
        json!({"id":80,"label":"1080P 高清","height":1080}),
        json!({"id":64,"label":"720P 高清","height":720}),
    ];
    let available: Vec<_> = formats.iter().collect();
    assert_eq!(pick_format(&available, 1080).unwrap()["id"], 80);
    assert_eq!(pick_format(&available, 720).unwrap()["id"], 64);
    assert_eq!(pick_format(&available, 0).unwrap()["id"], 127);
    // 全部超过上限时取已知高度最低的一档，而不是高度未知的格式。
    assert_eq!(pick_format(&available, 360).unwrap()["id"], 64);
    let unknown = [json!({"id":"a","height":0}), json!({"id":"b"})];
    let available: Vec<_> = unknown.iter().collect();
    assert_eq!(pick_format(&available, 1080).unwrap()["id"], "b");
}
#[tokio::test]
async fn batch_targets_with_the_same_title_get_numbered_names() {
    let (dir, b) = backend();
    let r = b
        .add_batch(
            "BV17x411w7KC\nhttps://youtu.be/jNQXAC9IVRw\nhttps://x.com/i/web/status/123",
            json!({"folder":dir.path()}),
        )
        .unwrap();
    let tasks: Vec<Task> = {
        let q = b.queue.lock();
        r["added"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| q.jobs[id.as_str().unwrap()].task.clone())
            .collect()
    };
    std::fs::write(dir.path().join("Same.mp4"), b"published").unwrap();
    // 磁盘上已有同名文件。
    let first = b
        .reserve_target(&tasks[0], "Same", "mp4", true)
        .await
        .unwrap();
    assert_eq!(first, dir.path().join("Same (2).mp4"));
    // 另一个未结束任务已登记同名目标。
    let second = b
        .reserve_target(&tasks[1], "Same", "mp4", true)
        .await
        .unwrap();
    assert_eq!(second, dir.path().join("Same (3).mp4"));
    // 大小写不同也视为同名（Windows文件名不区分大小写）。
    assert_eq!(
        b.reserve_target(&tasks[2], "SAME (3)", "mp4", true)
            .await
            .unwrap(),
        dir.path().join("SAME (3) (2).mp4")
    );
    // 重新登记自己的目标不会被自己占用。
    assert_eq!(
        b.reserve_target(&tasks[0], "Same", "mp4", true)
            .await
            .unwrap(),
        first
    );
    // 单视频不改名：磁盘同名或被其他任务登记时都在下载前报错。
    assert!(b
        .reserve_target(&tasks[2], "Same", "mp4", false)
        .await
        .is_err());
    assert!(b
        .reserve_target(&tasks[2], "SAME (3)", "mp4", false)
        .await
        .is_err());
    // 已结束任务的登记不再占用名称。
    b.queue
        .lock()
        .jobs
        .get_mut(&tasks[1].id)
        .unwrap()
        .view
        .state = "failed".into();
    assert_eq!(
        b.reserve_target(&tasks[2], "Same", "mp4", true)
            .await
            .unwrap(),
        dir.path().join("Same (3).mp4")
    );
}
#[test]
fn numbered_names_stay_within_the_name_limit() {
    let stem = "a".repeat(links::NAME_UNITS);
    assert_eq!(numbered_name(&stem, 1, "mp4"), format!("{stem}.mp4"));
    let name = numbered_name(&stem, 12, "mp4");
    assert_eq!(
        name,
        format!("{} (12).mp4", "a".repeat(links::NAME_UNITS - 5))
    );
    let emoji = numbered_name(&"🦀".repeat(70), 2, "mp4");
    assert!(emoji.trim_end_matches(".mp4").encode_utf16().count() <= links::NAME_UNITS);
}
#[test]
fn platform_work_only_counts_started_unfinished_jobs_of_that_platform() {
    let (dir, b) = backend();
    let r = b
        .add_batch(
            "BV17x411w7KC\nhttps://youtu.be/jNQXAC9IVRw",
            json!({"folder":dir.path()}),
        )
        .unwrap();
    let bili = r["added"][0].as_str().unwrap().to_owned();
    let youtube = r["added"][1].as_str().unwrap().to_owned();
    // 只在排队的任务不算。
    assert!(!b.queue.lock().has_started_platform_work("bilibili"));
    mark(&b, &bili, true, false, "downloading");
    mark(&b, &youtube, true, false, "downloading");
    assert!(b.queue.lock().has_started_platform_work("bilibili"));
    b.queue.lock().jobs.get_mut(&bili).unwrap().view.state = "completed".into();
    let q = b.queue.lock();
    assert!(!q.has_started_platform_work("bilibili"));
    assert!(q.has_started_platform_work("youtube"));
}
#[test]
fn simultaneous_submissions_do_not_duplicate_input() {
    let (dir, b) = backend();
    let gate = Arc::new(std::sync::Barrier::new(2));
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let b = b.clone();
            let gate = gate.clone();
            let folder = dir.path().to_owned();
            std::thread::spawn(move || {
                gate.wait();
                b.add_batch("BV17x411w7KC", json!({"folder":folder}))
                    .unwrap()["added"]
                    .as_array()
                    .unwrap()
                    .len()
            })
        })
        .collect();
    assert_eq!(
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .sum::<usize>(),
        1
    );
}

#[tokio::test]
async fn queued_single_keeps_its_result_after_clear_without_retaining_jobs() {
    let (dir, b) = backend();
    for _ in 0..300 {
        let (id, done) = b.queue_single(json!({"folder":dir.path()})).unwrap();
        assert_eq!(b.cancel(Some(&id)).await.unwrap()["cancelled"], true);
        assert!(b.queue.lock().jobs.is_empty());
        assert!(b.queue.lock().order.is_empty());
        b.clear_queue().unwrap();
        assert_eq!(wait(done).await.unwrap_err(), "下载已取消");
    }
}

#[test]
fn limit_preserves_line_numbers_and_first_occurrences() {
    let (dir, b) = backend();
    let options = json!({"folder":dir.path()});
    let rows = |start: usize, count: usize| {
        (start..start + count)
            .map(|n| format!("av{n}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(b.add_batch(&rows(1, 101), options.clone()).is_err());
    assert!(!b.queue.lock().has_work());
    for i in [1, 101, 201] {
        let added = b.add_batch(&rows(i, 100), options.clone()).unwrap();
        assert_eq!(added["added"].as_array().unwrap().len(), 100);
    }
    let result = b.add_batch("av3\n\nav301\nbad", options).unwrap();
    assert_eq!(result["duplicates"][0]["line"], 1);
    assert_eq!(result["invalid"][0]["line"], 3);
    assert_eq!(result["invalid"][1]["line"], 4);
    let q = b.queue.lock();
    assert_eq!(q.jobs.len(), BATCH_LIMIT);
    assert_eq!(q.inputs.len(), BATCH_LIMIT);
    assert_eq!(q.order.len(), BATCH_LIMIT);
}

#[test]
fn out_of_order_qualities_use_the_best_allowed_height() {
    let data = [
        json!({"height":360}),
        json!({"height":720,"id":1}),
        json!({"height":720,"id":2}),
        json!({"height":2160}),
    ];
    let formats = data.iter().collect::<Vec<_>>();
    assert_eq!(pick_format(&formats, 1080).unwrap()["id"], 1);
    assert_eq!(pick_format(&formats, 240).unwrap()["height"], 360);
    assert!(pick_format(&[], 720).is_none());
}

#[tokio::test]
async fn a_published_file_wins_a_late_cancel() {
    let (dir, b) = backend();
    let (id, receiver) = b.queue_single(json!({"folder":dir.path()})).unwrap();
    mark(&b, &id, true, false, "merging");
    let task = b.queue.lock().jobs[&id].task.clone();
    let target = dir.path().join("completed.mp4");
    std::fs::write(&target, b"completed").unwrap();
    {
        let mut files = task.files.lock();
        files.target = Some(target.clone());
        files.owned = true;
    }
    let cancel = b.cancel(Some(&id));
    tokio::pin!(cancel);
    assert!(tokio::time::timeout(Duration::from_millis(10), &mut cancel)
        .await
        .is_err());
    assert!(!task.cancel.is_cancelled());
    b.finish_task(task, Ok(json!({"file":target})), false).await;
    assert_eq!(cancel.await.unwrap()["cancelled"], false);
    assert_eq!(wait(receiver).await.unwrap()["file"], json!(target));
    assert_eq!(std::fs::read(target).unwrap(), b"completed");
    assert!(b.queue.lock().jobs.is_empty());
}

#[tokio::test]
async fn duplicate_waits_for_a_cancelling_owner_to_finish_publishing() {
    for published in [false, true] {
        let (dir, b) = backend();
        let added = b
            .add_batch("BV17x411w7KC\nav170001", json!({"folder":dir.path()}))
            .unwrap();
        let job = |i: usize| {
            let id = added["added"][i].as_str().unwrap();
            mark(&b, id, true, false, "parsing");
            b.queue.lock().jobs[id].task.clone()
        };
        let first = job(0);
        let next = job(1);
        let key = "bili:BV17x411w7KC";
        assert!(b.claim_video(&first, key.into()).await.unwrap());
        first.cancel.cancel();
        let claim = b.claim_video(&next, key.into());
        tokio::pin!(claim);
        assert!(futures_util::poll!(&mut claim).is_pending());
        let result = if published {
            first.files.lock().owned = true;
            Ok(json!({"file":"saved"}))
        } else {
            Err("下载已取消".into())
        };
        let owner = if published {
            first.id.clone()
        } else {
            next.id.clone()
        };
        b.finish_task(first, result, false).await;
        assert_eq!(claim.await.unwrap(), !published);
        assert_eq!(b.queue.lock().resolved[key], owner);
    }
}

#[tokio::test]
async fn cancelled_task_cannot_claim_a_canonical_video() {
    let (dir, b) = backend();
    let added = b
        .add_batch("av170001", json!({"folder":dir.path()}))
        .unwrap();
    let id = added["added"][0].as_str().unwrap();
    let task = b.queue.lock().jobs[id].task.clone();
    task.cancel.cancel();
    assert!(b.claim_video(&task, "same".into()).await.is_err());
    assert!(b.queue.lock().resolved.is_empty());
}
