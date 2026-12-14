use super::account::{nav_conclusion, NavState};
use super::*;
use crate::host::HeadlessHost;
use std::time::Instant;
#[derive(Default)]
struct ClosingHost {
    login_closed: AtomicBool,
}
impl DesktopHost for ClosingHost {
    fn emit(&self, _: &str, _: Value) {}
    fn close_login(&self) -> Result<(), String> {
        self.login_closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}
fn backend() -> (tempfile::TempDir, Arc<Backend>) {
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(Backend::new(dir.path().to_owned(), Arc::new(HeadlessHost)).unwrap());
    (dir, backend)
}
#[test]
fn profile_lock_protects_another_instances_temporary_files() {
    let (dir, backend) = backend();
    let file = dir.path().join("private-temp/owned.txt");
    std::fs::write(&file, b"test").unwrap();
    assert!(Backend::new(dir.path().to_owned(), Arc::new(HeadlessHost)).is_err());
    assert!(file.exists());
    drop(backend);
    assert!(Backend::new(dir.path().to_owned(), Arc::new(HeadlessHost)).is_ok());
    assert!(!file.exists());
}
#[tokio::test]
async fn cancelled_cache_hits_fail_without_network() {
    let (_dir, backend) = backend();
    backend.play_cache.lock().insert(
        "BV17x411w7KC:1:80".into(),
        (Instant::now(), Arc::new(json!({"quality":80}))),
    );
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(backend
        .play("BV17x411w7KC", &json!(1), 80, &cancel)
        .await
        .is_err());
}
#[test]
fn auth_changes_clear_cache_and_advance_epoch() {
    let (_dir, backend) = backend();
    backend
        .play_cache
        .lock()
        .insert("old".into(), (Instant::now(), Arc::new(json!({}))));
    let before = backend.auth_epoch.load(Ordering::SeqCst);
    backend.invalidate_play();
    assert!(backend.play_cache.lock().is_empty());
    assert!(backend.auth_epoch.load(Ordering::SeqCst) > before);
}
#[tokio::test]
async fn concurrent_close_requests_wait_for_the_same_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(ClosingHost::default());
    let backend = Arc::new(Backend::new(dir.path().to_owned(), host.clone()).unwrap());
    let added = backend
        .add_batch("BV17x411w7KC", json!({"folder":dir.path()}))
        .unwrap();
    let id = added["added"][0].as_str().unwrap();
    {
        let mut queue = backend.queue.lock();
        let job = queue.jobs.get_mut(id).unwrap();
        job.started = true;
        job.finishing = true;
        job.view.state = "merging".into();
    }
    let first = backend.shutdown();
    tokio::pin!(first);
    assert!(tokio::time::timeout(Duration::from_millis(10), &mut first)
        .await
        .is_err());
    let second = backend.shutdown();
    tokio::pin!(second);
    assert!(tokio::time::timeout(Duration::from_millis(10), &mut second)
        .await
        .is_err());
    assert!(!host.login_closed.load(Ordering::SeqCst));
    {
        let mut queue = backend.queue.lock();
        let job = queue.jobs.get_mut(id).unwrap();
        job.view.state = "completed".into();
        job.done.send_replace(Some(Ok(json!({"file":"saved"}))));
    }
    first.await;
    second.await;
    assert!(backend.queue.lock().closing);
    assert!(host.login_closed.load(Ordering::SeqCst));
}
#[test]
fn dash_cache_reuses_each_available_quality_and_keeps_pages_separate() {
    let (_dir, b) = backend();
    let data = json!({"dash":{"video":[{"id":80},{"id":112}]}});
    b.cache_play("BV1", &json!(1), 127, data.clone(), 0)
        .unwrap();
    for qn in [80, 112, 127] {
        let hit = b.cached_play(&format!("BV1:1:{qn}")).unwrap();
        assert_eq!(*hit, data);
        assert!(Arc::ptr_eq(&hit, &b.cached_play("BV1:1:127").unwrap()));
    }
    assert!(b.cached_play("BV1:2:80").is_none());
    assert!(b.cached_play("BV2:1:80").is_none());
}
#[test]
fn old_auth_results_and_expired_entries_cannot_populate_cache() {
    let (_dir, b) = backend();
    b.invalidate_play();
    assert!(b.cache_play("BV1", &json!(1), 127, json!({}), 0).is_err());
    assert!(b.play_cache.lock().is_empty());
    b.play_cache.lock().insert(
        "expired".into(),
        (
            Instant::now() - Duration::from_secs(61),
            Arc::new(json!({})),
        ),
    );
    assert!(b.cached_play("expired").is_none());
    assert!(b.play_cache.lock().is_empty());
}
#[test]
fn cache_is_bounded_and_non_dash_responses_do_not_alias_other_qualities() {
    let (_dir, b) = backend();
    b.cache_play("BV1", &json!(1), 80, json!({"accept_quality":[80,112]}), 0)
        .unwrap();
    assert!(b.cached_play("BV1:1:112").is_none());
    for cid in 2..90 {
        b.cache_play("BV1", &json!(cid), 80, json!({}), 0).unwrap();
    }
    assert_eq!(b.play_cache.lock().len(), 64);
}
#[test]
fn public_mode_does_not_read_saved_credentials() {
    let (dir, backend) = backend();
    std::fs::write(
        dir.path().join("external-x.bin"),
        b"invalid encrypted test data",
    )
    .unwrap();
    assert!(backend.cookie_file("x", "public").unwrap().is_none());
    assert!(backend.cookies.lock().is_empty());
}
#[test]
fn memory_cookie_and_temporary_cookie_are_removed_separately() {
    let (dir, backend) = backend();
    let sample = "# Netscape HTTP Cookie File\n.x.com\tTRUE\t/\tTRUE\t0\tauth_token\ttest-only\n";
    backend.save_cookie("x", sample.into(), false).unwrap();
    assert!(!dir.path().join("external-x.bin").exists());
    let file = backend.cookie_file("x", "session").unwrap().unwrap();
    let path = file.path().to_owned();
    assert!(path.exists());
    drop(file);
    assert!(!path.exists());
    assert!(backend.cookie("x").unwrap().is_some());
}
#[tokio::test]
async fn guest_account_check_skips_network_and_keeps_play_cache() {
    let (_dir, backend) = backend();
    backend
        .play_cache
        .lock()
        .insert("BV1:1:80".into(), (Instant::now(), Arc::new(json!({}))));
    let epoch = backend.auth_epoch.load(Ordering::SeqCst);
    let profile = backend.account().await;
    assert_eq!(profile, json!({"logged":false}));
    assert_eq!(backend.auth_epoch.load(Ordering::SeqCst), epoch);
    assert_eq!(backend.play_cache.lock().len(), 1);
}
#[test]
fn only_definite_nav_answers_change_login_state() {
    assert!(matches!(
        nav_conclusion(&json!({"code":0,"data":{"isLogin":true,"uname":"u","mid":1}})),
        NavState::LoggedIn(profile) if profile["mid"] == 1
    ));
    assert!(matches!(
        nav_conclusion(&json!({"code":-101,"message":"账号未登录","data":{"isLogin":false}})),
        NavState::LoggedOut
    ));
    assert!(matches!(
        nav_conclusion(&json!({"code":0,"data":{"isLogin":false}})),
        NavState::LoggedOut
    ));
    for body in [
        json!({"code":-412,"message":"请求被拦截"}),
        json!({"code":0,"data":{}}),
        json!({"message":"invalid"}),
    ] {
        assert!(
            matches!(nav_conclusion(&body), NavState::Unknown(_)),
            "{body}"
        );
    }
}
#[tokio::test]
async fn logout_refuses_while_bilibili_jobs_run_and_leaves_other_jobs_alone() {
    let (dir, b) = backend();
    let r = b
        .add_batch(
            "BV17x411w7KC\nav170001\nhttps://youtu.be/jNQXAC9IVRw",
            json!({"folder":dir.path()}),
        )
        .unwrap();
    let bili = r["added"][0].as_str().unwrap().to_owned();
    let queued_bili = r["added"][1].as_str().unwrap().to_owned();
    let youtube = r["added"][2].as_str().unwrap().to_owned();
    {
        let mut q = b.queue.lock();
        let job = q.jobs.get_mut(&bili).unwrap();
        job.started = true;
        job.view.state = "downloading".into();
    }
    assert!(b
        .clone()
        .dispatch(WindowRole::Main, "logout", vec![])
        .await
        .is_err());
    assert!(!b.queue.lock().jobs[&bili].task.cancel.is_cancelled());
    b.queue.lock().jobs.get_mut(&bili).unwrap().view.state = "completed".into();
    // 只在排队的B站任务不阻止退出，也不会被取消。
    assert_eq!(
        b.clone()
            .dispatch(WindowRole::Main, "logout", vec![])
            .await
            .unwrap(),
        json!(true)
    );
    let q = b.queue.lock();
    for id in [&queued_bili, &youtube] {
        assert_eq!(q.jobs[id].view.state, "queued");
        assert!(!q.jobs[id].task.cancel.is_cancelled());
    }
}
#[test]
fn settings_are_sanitized_on_read() {
    let (dir, backend) = backend();
    std::fs::write(
            dir.path().join("settings.json"),
            br##"{"color":"red;x","darkColor":"#ABCDEF","mode":"evil","blur":999,"theme":"x","performance":"yes","collapsed":true,"downloadDir":"relative","extra":1}"##,
        )
        .unwrap();
    let s = backend.settings();
    assert_eq!(s["color"], "#e7ebf2");
    assert_eq!(s["darkColor"], "#abcdef");
    assert_eq!(s["mode"], "color");
    assert_eq!(s["blur"], 40.0);
    assert_eq!(s["theme"], "light");
    assert_eq!(s["performance"], false);
    assert_eq!(s["collapsed"], true);
    assert_eq!(s["downloadDir"], json!(dir.path().join("downloads")));
    assert!(s.get("extra").is_none());
}
#[test]
fn remember_removal_failures_are_reported() {
    let (dir, backend) = backend();
    std::fs::create_dir(dir.path().join("external-x.bin")).unwrap();
    assert!(backend.save_cookie("x", "test".into(), false).is_err());
}

#[test]
fn updating_appearance_preserves_the_current_folder() {
    let (dir, b) = backend();
    let folder = dir.path().join("影片");
    b.update_settings(&Value::Null, Some(&folder)).unwrap();
    let stale = json!({"downloadDir":dir.path(), "theme":"dark"});
    let updated = b.update_settings(&stale, None).unwrap();
    assert_eq!(updated["theme"], "dark");
    assert_eq!(updated["downloadDir"], json!(folder));
    assert_eq!(b.settings(), updated);
}

#[test]
fn history_is_bounded_and_keeps_newest_first() {
    let (_dir, b) = backend();
    let items = (0..300).map(|i| json!({"taskId": i.to_string()})).collect();
    b.write("history", &Value::Array(items)).unwrap();
    b.history_add(json!({"taskId":"new"})).unwrap();
    let saved = b.read("history", Value::Null);
    assert_eq!(saved.as_array().unwrap().len(), 300);
    assert_eq!(saved[0]["taskId"], "new");
    assert_eq!(saved[299]["taskId"], "298");
    b.history_remove("new");
    assert_eq!(b.read("history", Value::Null)[0]["taskId"], "0");
}

#[test]
fn late_account_checks_do_not_replace_a_new_session() {
    let (_dir, b) = backend();
    let epoch = b.auth_epoch.load(Ordering::SeqCst);
    let new = json!({"logged":true,"mid":222});
    assert_eq!(
        b.commit_profile(epoch, NavState::LoggedIn(new.clone())),
        new
    );
    assert_eq!(b.commit_profile(epoch, NavState::LoggedOut), new);
    assert!(!b.expire_account(epoch));
    assert_eq!(*b.profile.lock(), new);
    b.logout().unwrap();
    assert_eq!(
        b.commit_profile(epoch, NavState::LoggedIn(new)),
        json!({"logged":false})
    );
}

#[test]
fn finished_cookie_dialog_rechecks_the_queue_before_committing() {
    let (dir, b) = backend();
    b.idle_accounts().unwrap();
    b.add_batch("https://x.com/i/web/status/1", json!({"folder":dir.path()}))
        .unwrap();
    assert!(b.save_cookie("x", "test".into(), false).is_err());
    assert!(b.cookies.lock().is_empty());
}

#[cfg(windows)]
#[test]
fn changing_cookie_persistence_keeps_the_same_session() {
    let (dir, b) = backend();
    let cookie = "# Netscape HTTP Cookie File\n.x.com\tTRUE\t/\tTRUE\t0\tauth_token\ttest-only\n";
    b.save_cookie("x", cookie.into(), false).unwrap();
    let epoch = b.external_version("x");
    let path = dir.path().join("external-x.bin");
    b.remember_cookie("x", true).unwrap();
    assert!(path.is_file());
    assert!(b.cookies.lock()["x"].persistent);
    b.remember_cookie("x", false).unwrap();
    assert!(!path.exists());
    assert_eq!(b.external_version("x"), epoch);
    assert!(b.cookie("x").unwrap().is_some());
    b.clear_cookie("x").unwrap();
    assert!(b.external_version("x") > epoch);
    assert!(b.remember_cookie("x", true).is_err());
}

#[tokio::test]
async fn login_commands_remain_limited_to_the_login_window() {
    let (_dir, b) = backend();
    for command in ["qr", "poll", "loginClose"] {
        assert!(b
            .clone()
            .dispatch(WindowRole::Main, command, vec![])
            .await
            .is_err());
    }
    for command in [
        "history",
        "settings",
        "externalState",
        "download",
        "library",
    ] {
        assert!(b
            .clone()
            .dispatch(WindowRole::Login, command, vec![])
            .await
            .is_err());
    }
    assert!(b
        .clone()
        .dispatch(WindowRole::Login, "windowAction", vec![json!("close")])
        .await
        .is_err());
    assert!(b
        .clone()
        .dispatch(WindowRole::Main, "externalClear", vec![json!("other")])
        .await
        .is_err());
}
