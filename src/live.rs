//! 运行状态共享（主线程写，设置窗口读）
//!
//! 设置窗口在独立线程运行，通过这里读取「微信是否在运行 / 当前提醒阶段 /
//! 最近一次提醒时间」用于界面上的运行状态显示。

use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Default)]
pub struct LiveStatus {
    /// 当前是否有微信进程在运行
    pub wechat_running: bool,
    /// 0 空闲 / 1 新消息 / 2 有提醒待查看
    pub phase: u8,
    /// 本轮提醒累计的新消息事件数
    pub new_count: u32,
    /// 最近一次提醒时间 "HH:MM:SS"，空 = 尚无提醒
    pub last_alert: String,
}

static LIVE: OnceLock<Mutex<LiveStatus>> = OnceLock::new();

fn cell() -> &'static Mutex<LiveStatus> {
    LIVE.get_or_init(|| Mutex::new(LiveStatus::default()))
}

pub fn set(s: LiveStatus) {
    if let Ok(mut g) = cell().lock() {
        *g = s;
    }
}

pub fn get() -> LiveStatus {
    cell().lock().map(|g| g.clone()).unwrap_or_default()
}
