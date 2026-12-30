//! 提醒状态机（纯逻辑，不依赖 Win32）
//!
//! 状态：
//!   Idle  空闲：灯带全黑，托盘图标空闲
//!   New   刚收到新消息：灯带播放「新消息灯效」，持续 new_effect_secs 秒
//!   Task  有提醒待查看：灯带切换到「有提醒灯效」，直到清除
//!
//! 清除条件（任一）：
//!   - 微信窗口切到前台（用户查看了微信）
//!   - 超过 auto_clear_secs 没有新消息（0 = 不自动清除）
//!   - 托盘菜单「清除提醒」

use std::time::Instant;

/// 提醒未清除时，两次事件间隔小于该值视为同一轮提醒（不重播灯效、不重复计数）
const RE_ALERT_GAP_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    New,
    Task,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 下发 NEW:<count>:<effect_new>
    New,
    /// 下发 TASK:<count>:<effect_task>
    Task,
    /// 下发 CLEAR
    Clear,
}

pub struct Reminder {
    phase: Phase,
    /// 最近一次新消息提醒的时间
    last_alert: Option<Instant>,
    /// 最近一次被接受的事件时间（用于防抖）
    last_event: Option<Instant>,
    /// 本轮提醒累计的新消息事件数
    new_count: u32,
}

impl Reminder {
    pub fn new() -> Self {
        Self {
            phase: Phase::Idle,
            last_alert: None,
            last_event: None,
            new_count: 0,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn new_count(&self) -> u32 {
        self.new_count
    }

    /// 收到一次微信提醒事件（任务栏闪动 / 消息浮窗）。
    ///
    /// - `debounce_ms` 内的重复事件直接忽略（同一次闪动的余波）；
    /// - 提醒尚未清除且距上次事件不到 `RE_ALERT_GAP_MS`：视为同一轮提醒的延续，
    ///   只刷新计时（新消息灯效多持续一会、自动清除顺延），不重复计数、不重播灯效；
    /// - 空闲状态，或距上次事件已超过 `RE_ALERT_GAP_MS`：视为新一轮提醒，
    ///   进入 New 状态并返回 Some(Action::New)。
    pub fn on_event(&mut self, now: Instant, debounce_ms: u64) -> Option<Action> {
        if let Some(t) = self.last_event {
            let gap_ms = now.duration_since(t).as_millis();
            if gap_ms < debounce_ms as u128 {
                return None;
            }
            if self.phase != Phase::Idle && gap_ms < RE_ALERT_GAP_MS as u128 {
                self.last_alert = Some(now);
                return None;
            }
        }
        self.last_event = Some(now);
        self.phase = Phase::New;
        self.last_alert = Some(now);
        self.new_count = self.new_count.saturating_add(1);
        Some(Action::New)
    }

    /// 微信窗口切到前台：清除提醒
    pub fn on_activated(&mut self) -> Option<Action> {
        if self.phase == Phase::Idle {
            self.new_count = 0;
            return None;
        }
        self.phase = Phase::Idle;
        self.new_count = 0;
        Some(Action::Clear)
    }

    /// 手动清除（托盘菜单 / 微信退出）
    pub fn clear(&mut self) -> Option<Action> {
        self.on_activated()
    }

    /// 定时推进：New -> Task 切换、超时自动清除
    pub fn tick(&mut self, now: Instant, new_effect_secs: u64, auto_clear_secs: u64) -> Option<Action> {
        let last = self.last_alert?;
        let elapsed = now.duration_since(last).as_secs();
        if self.phase == Phase::New && new_effect_secs > 0 && elapsed >= new_effect_secs {
            self.phase = Phase::Task;
            return Some(Action::Task);
        }
        if self.phase != Phase::Idle && auto_clear_secs > 0 && elapsed >= auto_clear_secs {
            self.phase = Phase::Idle;
            self.new_count = 0;
            return Some(Action::Clear);
        }
        None
    }
}
