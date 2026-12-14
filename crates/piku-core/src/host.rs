use serde_json::Value;
use std::{future::Future, path::PathBuf, pin::Pin};
pub type HostFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowRole {
    Main,
    Login,
}
/// 事件由宿主接收。桌面宿主另行实现窗口和文件选择器。
pub trait DesktopHost: Send + Sync {
    fn emit(&self, event: &str, payload: Value);
    fn video_dir(&self) -> Option<PathBuf> {
        None
    }
    fn pick_path(
        &self,
        _: bool,
        _: &str,
        _: &[&str],
    ) -> HostFuture<Result<Option<PathBuf>, String>> {
        Box::pin(async { Err("无界面模式不提供文件选择器".into()) })
    }
    fn open_login(&self) -> Result<(), String> {
        Err("无界面模式不提供登录窗口".into())
    }
    fn close_login(&self) -> Result<(), String> {
        Ok(())
    }
    fn window_state(&self, _: WindowRole) -> Result<Value, String> {
        Err("无界面模式没有窗口".into())
    }
    fn window_action(&self, _: WindowRole, _: &str) -> Result<Value, String> {
        Err("无界面模式没有窗口".into())
    }
}

/// 供核心测试与命令行工具使用，不创建窗口。
#[derive(Default)]
pub struct HeadlessHost;
impl DesktopHost for HeadlessHost {
    fn emit(&self, _: &str, _: Value) {}
}
