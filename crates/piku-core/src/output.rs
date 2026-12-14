use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tokio_util::sync::CancellationToken;

const OWNER_FILE: &str = ".piku-temp";
const TASK_PREFIX: &str = ".bilidown-";
const OUTPUT_PREFIX: &str = ".bilidown-output-";

/// 只有由本程序创建、标记与目录名相符的暂存目录才参与自动清理。
fn stage_in(parent: &Path, prefix: &str) -> io::Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new().prefix(prefix).tempdir_in(parent)?;
    let name = dir.path().file_name().unwrap().to_string_lossy();
    let mut marker = fs::File::create_new(dir.path().join(OWNER_FILE))?;
    marker.write_all(name.as_bytes())?;
    Ok(dir)
}

pub(crate) fn task_directory(folder: &Path) -> io::Result<tempfile::TempDir> {
    stage_in(folder, TASK_PREFIX)
}

fn ordinary(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !meta.is_symlink()
    }
}

fn is_stage(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if !name.starts_with(TASK_PREFIX)
        || !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && ordinary(&m))
    {
        return false;
    }
    let marker = path.join(OWNER_FILE);
    fs::symlink_metadata(&marker)
        .is_ok_and(|m| m.is_file() && ordinary(&m) && m.len() == name.len() as u64)
        && fs::read(marker).is_ok_and(|bytes| bytes == name.as_bytes())
}

fn aborted(cancel: &CancellationToken) -> io::Result<()> {
    if cancel.is_cancelled() {
        Err(io::Error::new(io::ErrorKind::Interrupted, "下载已取消"))
    } else {
        Ok(())
    }
}
#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}
#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
    fn GetVolumePathNameW(path: *const u16, root: *mut u16, len: u32) -> i32;
    fn GetVolumeInformationW(
        root: *const u16,
        name: *mut u16,
        name_len: u32,
        serial: *mut u32,
        max: *mut u32,
        flags: *mut u32,
        format: *mut u16,
        format_len: u32,
    ) -> i32;
}
pub fn move_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if unsafe { MoveFileExW(wide(src).as_ptr(), wide(dst).as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::hard_link(src, dst)?;
        fs::remove_file(src)
    }
}
#[cfg(windows)]
fn volume_info(path: &Path) -> io::Result<(u32, String)> {
    let mut root = vec![0u16; 32768];
    if unsafe { GetVolumePathNameW(wide(path).as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut flags = 0;
    let mut serial = 0;
    let mut max = 0;
    let mut name = vec![0u16; 64];
    if unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            &mut max,
            &mut flags,
            name.as_mut_ptr(),
            name.len() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    Ok((flags, String::from_utf16_lossy(&name[..end])))
}
#[cfg(windows)]
fn supports_links(path: &Path) -> io::Result<bool> {
    Ok(volume_info(path)?.0 & 0x00400000 != 0)
}
pub const FAT32_LIMIT: u64 = u32::MAX as u64;
pub const FAT32_LIMIT_MESSAGE: &str = "目标目录为FAT32，单个文件不能超过4GB，请改用NTFS或exFAT目录";
/// 目标目录所在卷的单文件大小上限；目前只识别FAT／FAT32的4GB限制。
pub fn file_size_limit(directory: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        volume_info(directory)
            .ok()
            .filter(|(_, fs)| fs.eq_ignore_ascii_case("FAT32") || fs.eq_ignore_ascii_case("FAT"))
            .map(|_| FAT32_LIMIT)
    }
    #[cfg(not(windows))]
    {
        let _ = directory;
        None
    }
}
fn fallback(error: &io::Error, src: &Path, target: &Path) -> bool {
    if !fs::symlink_metadata(src)
        .map(|m| m.is_file())
        .unwrap_or(false)
    {
        return false;
    }
    #[cfg(windows)]
    {
        match error.raw_os_error() {
            Some(17 | 50) => true,
            Some(1 | 5 | 267) => {
                supports_links(target.parent().unwrap_or(target)).is_ok_and(|x| !x)
            }
            _ => false,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        matches!(error.raw_os_error(), Some(18 | 95))
    }
}
/// 硬链接失败的原因是“卷不支持链接”而不是“跨卷”时，可直接改名发布。
fn rename_instead_of_copy(error: &io::Error) -> bool {
    cfg!(windows) && matches!(error.raw_os_error(), Some(1 | 5 | 50 | 267))
}
fn copy_checked(src: &Path, dst: &Path, cancel: &CancellationToken) -> io::Result<()> {
    let mut input = fs::File::open(src)?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)?;
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        aborted(cancel)?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n])?;
    }
    output.sync_all()?;
    aborted(cancel)
}
pub fn publish(
    src: &Path,
    target: &Path,
    cancel: &CancellationToken,
    on_created: impl FnOnce(),
) -> io::Result<()> {
    publish_inner(src, target, cancel, on_created, false, &copy_checked)
}
fn publish_inner(
    src: &Path,
    target: &Path,
    cancel: &CancellationToken,
    on_created: impl FnOnce(),
    force_copy: bool,
    copy: &dyn Fn(&Path, &Path, &CancellationToken) -> io::Result<()>,
) -> io::Result<()> {
    aborted(cancel)?;
    let direct = if force_copy {
        Err(io::Error::from_raw_os_error(17))
    } else {
        fs::hard_link(src, target)
    };
    let mut stage = None;
    let mut on_created = Some(on_created);
    let result = (|| {
        if let Err(error) = direct {
            if !force_copy && !fallback(&error, src, target) {
                return Err(error);
            }
            // 同卷但不支持硬链接（FAT32、部分网络共享）时直接以不替换方式改名，
            // 避免在目标卷上再复制一份，大文件也不需要双倍空间。
            if !force_copy && rename_instead_of_copy(&error) {
                aborted(cancel)?;
                match move_no_replace(src, target) {
                    Ok(()) => {
                        if let Some(created) = on_created.take() {
                            created();
                        }
                        return aborted(cancel);
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        return Err(error)
                    }
                    Err(_) => (),
                }
            }
            aborted(cancel)?;
            let parent = target
                .parent()
                .ok_or_else(|| io::Error::other("无效输出目录"))?;
            let directory = stage_in(parent, OUTPUT_PREFIX)?;
            let staged = directory.path().join("output");
            stage = Some(directory);
            copy(src, &staged, cancel)?;
            aborted(cancel)?;
            match fs::hard_link(&staged, target) {
                Ok(()) => (),
                Err(error) => {
                    if !fallback(&error, &staged, target) {
                        return Err(error);
                    }
                    move_no_replace(&staged, target)?;
                }
            }
        }
        // 发布后即使收到取消请求，也要保留正式文件。
        if let Some(created) = on_created.take() {
            created();
        }
        aborted(cancel)?;
        fs::remove_file(src)
    })();
    let cleanup = if let Some(stage) = stage {
        remove_stage(&stage.keep())
    } else {
        Ok(())
    };
    result.and(cleanup)
}

fn remove_stage(path: &Path) -> io::Result<()> {
    if !is_stage(path) {
        return match path.try_exists() {
            Ok(false) => Ok(()),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "暂存目录标记不匹配",
            )),
        };
    }
    check_stage_entries(path)?;
    remove_verified_stage(path)
}

fn check_stage_entries(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    let (_dir, probe) = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const DELETE: u32 = 0x0001_0000;
        let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;
        // 预检期间不共享删除权限，防止目录被改名或替换。
        let dir = fs::File::options()
            .read(true)
            .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE
            .custom_flags(flags)
            .open(path)?;
        if !ordinary(&dir.metadata()?) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "暂存目录是链接"));
        }
        let mut probe = fs::File::options();
        probe.access_mode(DELETE).custom_flags(flags);
        (dir, probe)
    };

    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if !ordinary(&entry.metadata()?) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "暂存目录包含链接",
            ));
        }
        // 仅探测删除权限。已有文件被占用时，保留标记供下次清理。
        #[cfg(windows)]
        probe.open(entry.path())?;
    }
    Ok(())
}

fn remove_verified_stage(path: &Path) -> io::Result<()> {
    // 整棵目录交给标准库删除，根目录被换成联接时也不会跟随。
    // 标记不保证最后删除，中途失败时不能沿可能已被替换的路径补写。
    fs::remove_dir_all(path)
}

/// 正式文件一经发布即属于用户，取消和收尾只清理本任务的暂存目录。
pub async fn cleanup_temp(folder: &Path, temp: Option<PathBuf>) -> Result<(), String> {
    let Some(temp) = temp else {
        return Ok(());
    };
    if temp.parent() != Some(folder) {
        return Err("暂存目录不匹配".into());
    }
    for attempt in 0..4 {
        let path = temp.clone();
        let result = tokio::task::spawn_blocking(move || remove_stage(&path))
            .await
            .map_err(|_| "无法读取暂存目录")?;
        match result {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Err(e.to_string()),
            Err(_) if attempt < 3 => {
                tokio::time::sleep(Duration::from_millis(150 * (attempt + 1))).await;
            }
            Err(_) => return Err("暂存文件仍被占用".into()),
        }
    }
    unreachable!()
}

fn fresh(path: &Path, max_age: Duration, depth: usize, budget: &mut usize) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return true;
    };
    let recent = meta
        .modified()
        .ok()
        .and_then(|time| SystemTime::now().duration_since(time).ok())
        .is_none_or(|age| age < max_age);
    if recent || !ordinary(&meta) {
        return true;
    }
    if !meta.is_dir() {
        return false;
    }
    if depth == 0 {
        return true;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return true;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return true;
        };
        if *budget == 0 {
            return true;
        }
        *budget -= 1;
        if fresh(&entry.path(), max_age, depth - 1, budget) {
            return true;
        }
    }
    false
}
/// 启动时清理已标记、整棵目录树都超过指定时长的暂存目录。
pub fn cleanup_stale(folder: &Path, max_age: Duration) -> usize {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let mut budget = 2000;
        if !is_stage(&path) || fresh(&path, max_age, 4, &mut budget) {
            continue;
        }
        if remove_stage(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn link_directory(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[cfg(windows)]
    fn link_directory(target: &Path, link: &Path) {
        let result = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn replacing_a_verified_stage_with_a_link_preserves_the_target() {
        let dir = test_dir();
        let stage = task_directory(dir.path()).unwrap().keep();
        let user = dir.path().join("user files");
        fs::create_dir(&user).unwrap();
        fs::write(user.join("video.mp4"), b"user data").unwrap();
        let marker = stage.file_name().unwrap().as_encoded_bytes();
        fs::write(user.join(OWNER_FILE), marker).unwrap();

        assert!(is_stage(&stage));
        check_stage_entries(&stage).unwrap();
        fs::rename(&stage, dir.path().join("original")).unwrap();
        link_directory(&user, &stage);
        assert_eq!(fs::read(stage.join("video.mp4")).unwrap(), b"user data");
        assert_eq!(
            remove_stage(&stage).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        #[cfg(windows)]
        assert_eq!(
            check_stage_entries(&stage).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(cleanup_stale(dir.path(), Duration::ZERO), 0);

        // 模拟检查完成后、实际删除前被换成链接。
        remove_verified_stage(&stage).unwrap();
        assert_eq!(
            fs::symlink_metadata(&stage).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(fs::read(user.join("video.mp4")).unwrap(), b"user data");
        assert_eq!(fs::read(user.join(OWNER_FILE)).unwrap(), marker);
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn cleanup_rejects_a_link_inside_the_stage_without_removing_the_marker() {
        let dir = test_dir();
        let stage = task_directory(dir.path()).unwrap().keep();
        let user = dir.path().join("user");
        fs::create_dir(&user).unwrap();
        fs::write(user.join("video.mp4"), b"user data").unwrap();
        link_directory(&user, &stage.join("link"));
        let result = cleanup_temp(dir.path(), Some(stage.clone())).await;
        assert_eq!(result.unwrap_err(), "暂存目录包含链接");
        assert!(is_stage(&stage));
        assert_eq!(fs::read(user.join("video.mp4")).unwrap(), b"user data");
    }

    #[test]
    fn stale_cleanup_only_removes_old_task_directories() {
        let d = test_dir();
        let stale = task_directory(d.path()).unwrap().keep();
        let user = d.path().join(".bilidown-archive");
        fs::create_dir(&user).unwrap();
        fs::write(user.join("video.mp4"), b"user data").unwrap();
        fs::write(stale.join("video"), b"partial").unwrap();
        fs::create_dir(d.path().join("keep-me")).unwrap();
        fs::write(d.path().join(".bilidown-file"), b"not a directory").unwrap();
        assert_eq!(cleanup_stale(d.path(), Duration::from_secs(86400)), 0);
        assert!(stale.exists());
        assert_eq!(cleanup_stale(d.path(), Duration::ZERO), 1);
        assert!(!stale.exists());
        assert_eq!(fs::read(user.join("video.mp4")).unwrap(), b"user data");
        assert!(d.path().join("keep-me").exists());
        assert!(d.path().join(".bilidown-file").exists());
    }
    #[cfg(windows)]
    #[test]
    fn locked_partial_file_preserves_the_marker_for_the_next_cleanup() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = test_dir();
        let temp = task_directory(dir.path()).unwrap().keep();
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(temp.join("video"))
            .unwrap();
        assert!(remove_stage(&temp).is_err());
        assert!(is_stage(&temp));
        drop(file);
        assert_eq!(cleanup_stale(dir.path(), Duration::ZERO), 1);
        assert!(!temp.exists());
    }

    #[test]
    fn rename_fallback_is_limited_to_link_support_errors() {
        assert!(!rename_instead_of_copy(&io::Error::from_raw_os_error(17)));
        assert!(!rename_instead_of_copy(&io::Error::from_raw_os_error(183)));
        assert_eq!(
            rename_instead_of_copy(&io::Error::from_raw_os_error(1)),
            cfg!(windows)
        );
    }
    fn test_dir() -> tempfile::TempDir {
        match std::env::var_os("PIKU_OUTPUT_TEST_ROOT") {
            Some(root) => tempfile::tempdir_in(root).unwrap(),
            None => tempfile::tempdir().unwrap(),
        }
    }
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    #[test]
    fn publish_records_ownership_and_removes_source() {
        let d = test_dir();
        let src = d.path().join("src");
        let dst = d.path().join("dst");
        fs::write(&src, b"complete").unwrap();
        let mut owned = false;
        publish(&src, &dst, &CancellationToken::new(), || owned = true).unwrap();
        assert!(owned);
        assert_eq!(fs::read(dst).unwrap(), b"complete");
        assert!(!src.exists());
    }
    #[test]
    fn publishes_between_test_and_system_directories() {
        let test = test_dir();
        let system = tempfile::tempdir().unwrap();
        for (source, target) in [(system.path(), test.path()), (test.path(), system.path())] {
            let src = source.join("cross-source");
            let dst = target.join("cross-target");
            fs::write(&src, b"complete cross-volume output").unwrap();
            let mut owned = false;
            publish(&src, &dst, &CancellationToken::new(), || owned = true).unwrap();
            assert!(owned);
            assert!(!src.exists());
            assert_eq!(fs::read(&dst).unwrap(), b"complete cross-volume output");
            fs::remove_file(dst).unwrap();
        }
    }
    #[test]
    fn directories_never_enter_unsupported_link_fallback() {
        let dir = test_dir();
        assert!(!fallback(
            &io::Error::from_raw_os_error(50),
            dir.path(),
            &dir.path().join("target")
        ));
    }
    #[test]
    fn existing_target_is_never_overwritten() {
        let d = test_dir();
        let src = d.path().join("src");
        let dst = d.path().join("dst");
        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"existing").unwrap();
        assert!(publish(&src, &dst, &CancellationToken::new(), || panic!(
            "not owned"
        ))
        .is_err());
        assert_eq!(fs::read(dst).unwrap(), b"existing");
        assert!(src.exists());
    }
    #[test]
    fn failed_copy_leaves_no_final_or_stage() {
        let d = test_dir();
        let src = d.path().join("src");
        let dst = d.path().join("dst");
        fs::write(&src, b"new").unwrap();
        let result = publish_inner(
            &src,
            &dst,
            &CancellationToken::new(),
            || panic!("not owned"),
            true,
            &|_, dst, _| {
                fs::write(dst, b"partial")?;
                Err(io::Error::from_raw_os_error(112))
            },
        );
        assert!(result.is_err());
        assert!(!dst.exists());
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }
    #[test]
    fn cancellation_during_copy_cleans_stage() {
        let d = test_dir();
        let src = d.path().join("src");
        let dst = d.path().join("dst");
        fs::write(&src, b"new").unwrap();
        let token = CancellationToken::new();
        let result = publish_inner(
            &src,
            &dst,
            &token,
            || panic!("not owned"),
            true,
            &|_, p, t| {
                fs::write(p, b"partial")?;
                t.cancel();
                Ok(())
            },
        );
        assert!(result.is_err());
        assert!(!dst.exists());
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }
    #[test]
    fn cancellation_after_publish_records_owner() {
        let d = test_dir();
        let src = d.path().join("src");
        let dst = d.path().join("dst");
        fs::write(&src, b"new").unwrap();
        let token = CancellationToken::new();
        let owned = AtomicBool::new(false);
        assert!(publish(&src, &dst, &token, || {
            owned.store(true, Ordering::SeqCst);
            token.cancel();
        })
        .is_err());
        assert!(owned.load(Ordering::SeqCst));
        assert!(dst.exists());
    }
    #[test]
    fn simultaneous_publish_has_one_winner() {
        let d = test_dir();
        let dst = d.path().join("dst");
        let gate = Arc::new(std::sync::Barrier::new(2));
        let mut threads = Vec::new();
        for i in 0..2 {
            let src = d.path().join(format!("s{i}"));
            fs::write(&src, format!("task{i}")).unwrap();
            let dst = dst.clone();
            let gate = gate.clone();
            threads.push(std::thread::spawn(move || {
                gate.wait();
                publish_inner(
                    &src,
                    &dst,
                    &CancellationToken::new(),
                    || {},
                    true,
                    &copy_checked,
                )
                .is_ok()
            }));
        }
        assert_eq!(
            threads
                .into_iter()
                .filter_map(|h| h.join().ok())
                .filter(|x| *x)
                .count(),
            1
        );
        assert!(matches!(
            fs::read_to_string(dst).unwrap().as_str(),
            "task0" | "task1"
        ));
        assert!(!fs::read_dir(d.path()).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".bilidown-output-")));
    }
    #[tokio::test]
    async fn cleanup_refuses_other_task_paths() {
        let d = test_dir();
        let other = test_dir();
        assert!(cleanup_temp(d.path(), Some(other.path().to_owned()))
            .await
            .is_err());
        assert!(other.path().exists());
    }

    #[test]
    fn stale_cleanup_keeps_renamed_and_uninspected_directories() {
        let d = test_dir();
        let renamed = d.path().join(".bilidown-renamed");
        let stale = task_directory(d.path()).unwrap().keep();
        fs::rename(stale, &renamed).unwrap();
        let deep = task_directory(d.path()).unwrap().keep();
        fs::create_dir_all(deep.join("1/2/3/4/5")).unwrap();
        let staging = stage_in(d.path(), OUTPUT_PREFIX).unwrap().keep();
        assert_eq!(cleanup_stale(d.path(), Duration::ZERO), 1);
        assert!(!staging.exists());
        assert!(renamed.exists());
        assert!(deep.exists());
    }
    #[tokio::test]
    async fn cleanup_temp_requires_the_matching_ownership_marker() {
        let d = test_dir();
        let user = d.path().join(".bilidown-keep");
        fs::create_dir(&user).unwrap();
        assert!(cleanup_temp(d.path(), Some(user.clone())).await.is_err());
        assert!(user.is_dir());
        let temp = task_directory(d.path()).unwrap().keep();
        cleanup_temp(d.path(), Some(temp.clone())).await.unwrap();
        assert!(!temp.exists());
        cleanup_temp(d.path(), Some(temp)).await.unwrap();
    }
}
