//! 主程序：隐藏窗口消息循环（Shell Hook 监听 + 托盘图标 + 定时器状态机）
//!
//! 监听原理（只读系统广播，不读取微信数据、不注入微信进程）：
//!   1. RegisterShellHookWindow 注册后，微信收到新消息而窗口不在前台时会请求任务栏
//!      闪动（FlashWindowEx），系统广播 HSHELL_FLASH —— 主信号，微信 4.x 实测有效。
//!   2. SetWinEventHook(EVENT_OBJECT_SHOW) 监听微信进程新出现的置顶小浮窗（消息预览
//!      卡片）—— 补充信号，覆盖微信隐藏在系统托盘、没有任务栏按钮的场景。
//!   3. HSHELL_WINDOWACTIVATED：微信窗口切到前台（用户查看了微信）→ 清除提醒。
//!
//! 提醒状态机见 state.rs：New（新消息灯效）→ Task（有提醒灯效）→ Idle（全黑）。

use crate::config::Config;
use crate::live::{self, LiveStatus};
use crate::serial::{LightCommand, SerialBridge};
use crate::state::{Action, Phase, Reminder};
use crate::ui;
use crate::wechat;

use anyhow::{anyhow, Result};
use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BI_RGB, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetForegroundWindow,
    GetMessageW, GetWindowLongW, GetWindowRect, IsWindowVisible, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterShellHookWindow, RegisterWindowMessageW,
    SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage, EVENT_OBJECT_SHOW, GWL_EXSTYLE,
    ICONINFO, IDC_ARROW, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WNDCLASSEXW, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK,
    WM_NULL, WM_RBUTTONUP, WM_TIMER, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const HOST_CLASS: &str = "WechatLightHost";
/// 托盘图标回调消息
const WM_TRAY: u32 = WM_APP + 1;
const TIMER_ID: usize = 1;
const TIMER_MS: u32 = 250;
const TRAY_UID: u32 = 1;
/// Shell Hook 广播：任务栏按钮请求关注（闪动）
const HSHELL_FLASH: u32 = 0x8006;
/// Shell Hook 广播：窗口被激活
const HSHELL_WINDOWACTIVATED: u32 = 4;
/// 微信进程存在性检查间隔
const PROC_CHECK_INTERVAL: Duration = Duration::from_secs(2);

// 托盘菜单命令
const IDM_SETTINGS: usize = 1;
const IDM_TEST: usize = 2;
const IDM_CLEAR: usize = 3;
const IDM_QUIT: usize = 4;

/// 32x32 托盘图标（RGBA 原始字节，由 scripts/gen_icon.py 生成）：
/// 空闲 = 微信绿底白铃铛，告警 = 红橙底白铃铛
const TRAY_IDLE_RGBA: &[u8] = include_bytes!("../assets/tray_idle.rgba");
const TRAY_ALERT_RGBA: &[u8] = include_bytes!("../assets/tray_alert.rgba");

struct AppState {
    cfg_path: PathBuf,
    cfg: Config,
    cfg_mtime: Option<SystemTime>,
    hwnd: HWND,
    shell_msg: u32,
    taskbar_msg: u32,
    tray_added: bool,
    icon_idle: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    icon_alert: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    serial: Option<SerialBridge>,
    reminder: Reminder,
    wechat_running: bool,
    last_proc_check: Option<Instant>,
    last_alert_text: String,
    tray_alert: bool,
    tray_tip: String,
    win_event_hook: HWINEVENTHOOK,
}

thread_local! {
    static STATE: RefCell<Option<AppState>> = RefCell::new(None);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

fn local_hms() -> String {
    unsafe {
        let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
    }
}

/// 由 32x32 RGBA 数据创建 HICON
unsafe fn make_hicon(rgba: &[u8], size: i32) -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    if rgba.len() != (size * size * 4) as usize {
        return 0;
    }
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of_val(&bmi.bmiHeader) as u32;
    bmi.bmiHeader.biWidth = size;
    bmi.bmiHeader.biHeight = -size; // 自顶向下
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbm = CreateDIBSection(0, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
    if hbm == 0 || bits.is_null() {
        return 0;
    }
    let dst = bits as *mut u8;
    for i in 0..(size * size) as usize {
        let s = i * 4;
        *dst.add(s) = rgba[s + 2];
        *dst.add(s + 1) = rgba[s + 1];
        *dst.add(s + 2) = rgba[s];
        *dst.add(s + 3) = rgba[s + 3];
    }
    let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
    let ii = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: hbm,
    };
    let hicon = CreateIconIndirect(&ii);
    DeleteObject(hbm as _);
    if mask != 0 {
        DeleteObject(mask as _);
    }
    hicon
}

unsafe fn make_nid(hwnd: HWND, icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON, tip: &str) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_UID;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = icon;
    let units: Vec<u16> = tip.encode_utf16().take(127).collect();
    nid.szTip[..units.len()].copy_from_slice(&units);
    nid
}

fn publish_live(st: &AppState) {
    live::set(LiveStatus {
        wechat_running: st.wechat_running,
        phase: match st.reminder.phase() {
            Phase::Idle => 0,
            Phase::New => 1,
            Phase::Task => 2,
        },
        new_count: st.reminder.new_count(),
        last_alert: st.last_alert_text.clone(),
    });
}

impl AppState {
    /// 按当前状态刷新托盘图标与提示文字（无变化时不调用系统 API）
    unsafe fn refresh_tray(&mut self) {
        let alert = self.reminder.phase() != Phase::Idle && self.cfg.alerts.tray_enabled;
        let icon = if alert { self.icon_alert } else { self.icon_idle };
        let tip = if !self.wechat_running {
            "微信灯带提醒：微信未运行".to_string()
        } else if alert {
            format!("微信灯带提醒：有新消息（{} 次）", self.reminder.new_count())
        } else {
            "微信灯带提醒：监听中".to_string()
        };
        if self.tray_added && self.tray_alert == alert && self.tray_tip == tip {
            return;
        }
        let nid = make_nid(self.hwnd, icon, &tip);
        let msg = if self.tray_added { NIM_MODIFY } else { NIM_ADD };
        if Shell_NotifyIconW(msg, &nid) != 0 {
            self.tray_added = true;
            self.tray_alert = alert;
            self.tray_tip = tip;
        }
    }

    /// 把状态机动作下发到串口并刷新托盘/运行状态
    unsafe fn apply_action(&mut self, action: Action) {
        match action {
            Action::New => {
                self.last_alert_text = local_hms();
                if let Some(s) = &self.serial {
                    s.send(LightCommand::New {
                        count: self.reminder.new_count() as usize,
                        effect: self.cfg.led.effect_new.clone(),
                    });
                }
                println!("[提醒] 微信有新消息（本轮第 {} 次）", self.reminder.new_count());
            }
            Action::Task => {
                if let Some(s) = &self.serial {
                    s.send(LightCommand::Task {
                        count: self.reminder.new_count() as usize,
                        effect: self.cfg.led.effect_task.clone(),
                    });
                }
                println!("[提醒] 切换到「有提醒」灯效");
            }
            Action::Clear => {
                if let Some(s) = &self.serial {
                    s.send(LightCommand::Clear);
                }
                println!("[提醒] 已清除提醒");
            }
        }
        self.refresh_tray();
        publish_live(self);
    }
}

/// 收到一次微信提醒事件（任务栏闪动 / 消息浮窗）→ 推进状态机
unsafe fn trigger_alert() {
    STATE.with(|s| {
        let mut b = s.borrow_mut();
        let Some(st) = b.as_mut() else { return };
        let now = Instant::now();
        if let Some(action) = st.reminder.on_event(now, st.cfg.watch.debounce_ms) {
            st.apply_action(action);
        }
    });
}

/// 微信窗口被激活（切到前台）→ 清除提醒
unsafe fn on_window_activated(hwnd: HWND) {
    STATE.with(|s| {
        let mut b = s.borrow_mut();
        let Some(st) = b.as_mut() else { return };
        if !wechat::is_wechat_hwnd(hwnd, &st.cfg.process_list()) {
            return;
        }
        if let Some(action) = st.reminder.on_activated() {
            st.apply_action(action);
        }
    });
}

/// WinEvent 回调（主线程消息循环内派发）：微信进程新出现置顶小浮窗 → 视为一次提醒
unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event != EVENT_OBJECT_SHOW || hwnd == 0 || id_object != 0 || id_child != 0 {
        return;
    }
    let candidate = STATE.with(|s| {
        let b = s.borrow();
        let Some(st) = b.as_ref() else { return false };
        if !st.cfg.watch.popup_detect {
            return false;
        }
        let names = st.cfg.process_list();
        if !wechat::is_wechat_hwnd(hwnd, &names) {
            return false;
        }
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return false;
            }
            // 用户正在使用微信（微信窗口在前台）时不提醒：打开设置、查看图片等不误报
            let fg = GetForegroundWindow();
            if wechat::is_wechat_hwnd(fg, &names) {
                return false;
            }
            // 只认置顶/工具类型的小浮窗（消息预览卡片），主窗口等大窗口不算
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if ex & (WS_EX_TOPMOST | WS_EX_TOOLWINDOW) == 0 {
                return false;
            }
            let mut rc: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut rc) == 0 {
                return false;
            }
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
            if w <= 0 || h <= 0 || w > 560 || h > 420 || w * h < 40 * 30 {
                return false;
            }
        }
        true
    });
    if candidate {
        trigger_alert();
    }
}

/// 定时器：配置热加载 + 微信进程检查 + 状态机推进 + 托盘刷新
unsafe fn on_timer() {
    // 1) 配置热加载（设置窗口保存后自动生效）
    let pending = STATE.with(|s| {
        let b = s.borrow();
        let Some(st) = b.as_ref() else { return None };
        let m = file_mtime(&st.cfg_path);
        if m.is_some() && m != st.cfg_mtime {
            Some((st.cfg_path.clone(), m))
        } else {
            None
        }
    });
    if let Some((path, mtime)) = pending {
        match Config::load(&path) {
            Ok(new_cfg) => {
                STATE.with(|s| {
                    let mut b = s.borrow_mut();
                    let Some(st) = b.as_mut() else { return };
                    let rebuild_serial = new_cfg.alerts.serial_enabled
                        != st.cfg.alerts.serial_enabled
                        || new_cfg.serial.port != st.cfg.serial.port
                        || new_cfg.serial.baud_rate != st.cfg.serial.baud_rate
                        || new_cfg.led.count != st.cfg.led.count
                        || new_cfg.led.brightness != st.cfg.led.brightness
                        || new_cfg.led.step_delay_ms != st.cfg.led.step_delay_ms
                        || new_cfg.led.new_color != st.cfg.led.new_color
                        || new_cfg.led.task_color != st.cfg.led.task_color
                        || new_cfg.led.effect_new != st.cfg.led.effect_new
                        || new_cfg.led.effect_task != st.cfg.led.effect_task;
                    let autostart_changed = new_cfg.ui.autostart != st.cfg.ui.autostart;
                    st.cfg = new_cfg;
                    st.cfg_mtime = mtime;
                    if rebuild_serial {
                        st.serial = if st.cfg.alerts.serial_enabled {
                            match SerialBridge::start(&st.cfg.serial, &st.cfg.led) {
                                Ok(s) => Some(s),
                                Err(e) => {
                                    eprintln!("[提醒] 串口通道初始化失败，已跳过: {}", e);
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        // 重建后补发当前灯效状态
                        if let Some(s) = &st.serial {
                            match st.reminder.phase() {
                                Phase::Idle => s.send(LightCommand::Clear),
                                Phase::New => s.send(LightCommand::New {
                                    count: st.reminder.new_count() as usize,
                                    effect: st.cfg.led.effect_new.clone(),
                                }),
                                Phase::Task => s.send(LightCommand::Task {
                                    count: st.reminder.new_count() as usize,
                                    effect: st.cfg.led.effect_task.clone(),
                                }),
                            }
                        }
                    }
                    if autostart_changed {
                        if let Err(e) =
                            crate::autostart::sync_current(st.cfg.ui.autostart, &st.cfg_path)
                        {
                            eprintln!("[开机启动] 同步启动项失败: {}", e);
                        }
                    }
                    st.refresh_tray();
                    publish_live(st);
                });
                println!("[配置] 检测到变更，已重新加载");
            }
            Err(e) => {
                eprintln!("[配置] 重新加载失败，继续使用旧配置: {}", e);
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.cfg_mtime = mtime;
                    }
                });
            }
        }
    }

    // 2) 进程检查 + 状态机推进 + 托盘刷新
    STATE.with(|s| {
        let mut b = s.borrow_mut();
        let Some(st) = b.as_mut() else { return };
        let now = Instant::now();

        let due = st
            .last_proc_check
            .map(|t| now.duration_since(t) >= PROC_CHECK_INTERVAL)
            .unwrap_or(true);
        if due {
            st.last_proc_check = Some(now);
            let running = wechat::wechat_running(&st.cfg.process_list());
            if running != st.wechat_running {
                st.wechat_running = running;
                if !running {
                    // 微信已退出：清除提醒
                    if let Some(action) = st.reminder.clear() {
                        st.apply_action(action);
                    }
                }
                st.refresh_tray();
                publish_live(st);
            }
        }

        if let Some(action) =
            st.reminder
                .tick(now, st.cfg.watch.new_effect_secs, st.cfg.watch.auto_clear_secs)
        {
            st.apply_action(action);
        }
        st.refresh_tray();
    });
}

unsafe fn show_menu(hwnd: HWND) {
    let (phase, cfg_path) = STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| (st.reminder.phase(), st.cfg_path.clone()))
            .unwrap_or((Phase::Idle, PathBuf::new()))
    });
    let menu = CreatePopupMenu();
    if menu == 0 {
        return;
    }
    let w_settings = wide("打开设置");
    AppendMenuW(menu, MF_STRING, IDM_SETTINGS, w_settings.as_ptr());
    let w_test = wide("测试提醒");
    AppendMenuW(menu, MF_STRING, IDM_TEST, w_test.as_ptr());
    let clear_flags = if phase != Phase::Idle {
        MF_STRING
    } else {
        MF_STRING | MF_GRAYED
    };
    let w_clear = wide("清除提醒");
    AppendMenuW(menu, clear_flags, IDM_CLEAR, w_clear.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    let w_quit = wide("退出");
    AppendMenuW(menu, MF_STRING, IDM_QUIT, w_quit.as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    match cmd as usize {
        IDM_SETTINGS => ui::open_settings_window(cfg_path),
        IDM_TEST => trigger_alert(),
        IDM_CLEAR => {
            STATE.with(|s| {
                let mut b = s.borrow_mut();
                if let Some(st) = b.as_mut() {
                    if let Some(action) = st.reminder.clear() {
                        st.apply_action(action);
                    }
                }
            });
        }
        IDM_QUIT => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

unsafe fn cleanup() {
    STATE.with(|s| {
        let mut b = s.borrow_mut();
        let Some(st) = b.as_mut() else { return };
        if st.tray_added {
            let nid = make_nid(st.hwnd, st.icon_idle, "");
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            st.tray_added = false;
        }
        if st.icon_idle != 0 {
            DestroyIcon(st.icon_idle);
            st.icon_idle = 0;
        }
        if st.icon_alert != 0 {
            DestroyIcon(st.icon_alert);
            st.icon_alert = 0;
        }
        if st.win_event_hook != 0 {
            UnhookWinEvent(st.win_event_hook);
            st.win_event_hook = 0;
        }
        st.serial = None;
    });
}

unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let (shell_msg, taskbar_msg) = STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| (st.shell_msg, st.taskbar_msg))
            .unwrap_or((0, 0))
    });

    // Shell Hook 广播
    if shell_msg != 0 && msg == shell_msg {
        match wparam as u32 {
            HSHELL_FLASH => {
                let target = lparam as HWND;
                let is_wechat = STATE.with(|s| {
                    s.borrow()
                        .as_ref()
                        .map(|st| wechat::is_wechat_hwnd(target, &st.cfg.process_list()))
                        .unwrap_or(false)
                });
                if is_wechat {
                    trigger_alert();
                }
            }
            HSHELL_WINDOWACTIVATED => {
                on_window_activated(lparam as HWND);
            }
            _ => {}
        }
        return 0;
    }

    // Explorer 重启后重新添加托盘图标
    if taskbar_msg != 0 && msg == taskbar_msg {
        STATE.with(|s| {
            if let Some(st) = s.borrow_mut().as_mut() {
                st.tray_added = false;
                st.refresh_tray();
            }
        });
        return 0;
    }

    match msg {
        WM_TRAY => {
            let ev = (lparam & 0xFFFF) as u32;
            match ev {
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                WM_LBUTTONDBLCLK => {
                    let p = STATE.with(|s| s.borrow().as_ref().map(|st| st.cfg_path.clone()));
                    if let Some(p) = p {
                        ui::open_settings_window(p);
                    }
                }
                _ => {}
            }
            0
        }
        WM_TIMER => {
            on_timer();
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            cleanup();
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 启动时定位微信程序：配置里的路径有效则直接用；否则自动查找（注册表 / 卸载信息 /
/// 运行中进程 / 常见目录），找到后把路径写回配置；找不到则弹窗让用户手动定位。
/// 随后检查微信是否已运行，未运行且开启了 watch.auto_launch 时自动启动微信。
fn prepare_wechat(cfg_path: &Path, cfg: &mut Config) -> Option<PathBuf> {
    // 1) 配置里已有且文件存在：直接使用
    let mut exe: Option<PathBuf> = None;
    let configured = cfg.watch.wechat_path.trim().to_string();
    if !configured.is_empty() {
        let p = PathBuf::from(&configured);
        if p.is_file() {
            exe = Some(p);
        } else {
            println!("[启动] 配置中的微信路径不存在: {}，重新查找", configured);
        }
    }

    // 2) 自动查找；找不到时弹窗让用户手动定位
    if exe.is_none() {
        if let Some(p) = wechat::locate_wechat(&cfg.process_list()) {
            println!("[启动] 已定位微信: {}", p.display());
            exe = Some(p);
        } else {
            println!("[启动] 未能自动找到微信程序，提示用户手动定位");
            exe = wechat::prompt_locate_wechat();
            match &exe {
                Some(p) => println!("[启动] 用户手动定位微信: {}", p.display()),
                None => println!("[启动] 未定位到微信程序，本次不自动启动微信（手动打开微信后监听仍正常工作）"),
            }
        }
        // 3) 写回配置：wechat_path + 把程序文件名补进监听进程列表
        if let Some(p) = &exe {
            let path_str = p.display().to_string();
            let fname = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let mut changed = cfg.watch.wechat_path != path_str;
            cfg.watch.wechat_path = path_str.clone();
            if !fname.is_empty() && !cfg.process_list().contains(&fname.to_ascii_lowercase()) {
                let head = cfg
                    .watch
                    .processes
                    .trim()
                    .trim_end_matches(|c: char| c == ',' || c == '，' || c == ';' || c == '；' || c.is_whitespace());
                cfg.watch.processes = if head.is_empty() {
                    fname.clone()
                } else {
                    format!("{},{}", head, fname)
                };
                changed = true;
            }
            if changed {
                match cfg.save(cfg_path) {
                    Ok(()) => println!("[配置] 已写入微信路径: {}", path_str),
                    Err(e) => eprintln!("[配置] 写入微信路径失败: {}", e),
                }
            }
        }
    }

    // 4) 启动时检查微信是否已运行，未运行则自动启动
    let names = cfg.process_list();
    if wechat::wechat_running(&names) {
        println!("[启动] 微信已在运行，无需启动");
    } else if cfg.watch.auto_launch {
        match &exe {
            Some(p) => match wechat::launch_wechat(p) {
                Ok(()) => println!("[启动] 微信未运行，已启动: {}", p.display()),
                Err(e) => {
                    eprintln!("[启动] 启动微信失败: {} ({})", p.display(), e);
                    wechat::warn_box(&format!(
                        "自动启动微信失败：\n{}\n\n{}\n\n请手动打开微信，或检查配置文件 [watch] wechat_path 是否指向 Weixin.exe。",
                        p.display(),
                        e
                    ));
                }
            },
            None => println!("[启动] 微信未运行，且未定位到微信程序，无法自动启动（手动打开微信后监听仍正常工作）"),
        }
    } else {
        println!("[启动] 微信未运行（watch.auto_launch = false，不自动启动）");
    }

    exe
}

/// 启动后台常驻主循环（阻塞直到退出）
pub fn run(cfg_path: PathBuf, cfg: Config) -> Result<()> {
    let mut cfg = cfg;
    println!("=== 微信灯带提醒 v{} ===", env!("CARGO_PKG_VERSION"));

    // 启动时定位微信程序（首次启动自动查找并写入配置，找不到提示手动定位），未运行则启动微信
    prepare_wechat(&cfg_path, &mut cfg);

    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        if hinst == 0 {
            return Err(anyhow!("获取模块句柄失败"));
        }
        let cls = wide(HOST_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(host_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: 0,
            hCursor: LoadCursorW(0, IDC_ARROW),
            hbrBackground: 0,
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: 0,
        };
        RegisterClassExW(&wc);

        let title = wide("wechat-light");
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            0,
            0,
            hinst,
            std::ptr::null(),
        );
        if hwnd == 0 {
            return Err(anyhow!("创建消息窗口失败"));
        }

        let shell_name = wide("SHELLHOOK");
        let taskbar_name = wide("TaskbarCreated");
        let shell_msg = RegisterWindowMessageW(shell_name.as_ptr());
        let taskbar_msg = RegisterWindowMessageW(taskbar_name.as_ptr());
        // 注册 Shell Hook：接收任务栏闪动(HSHELL_FLASH)与窗口激活广播
        let shell_ok = RegisterShellHookWindow(hwnd) != 0;

        let icon_idle = make_hicon(TRAY_IDLE_RGBA, 32);
        let icon_alert = make_hicon(TRAY_ALERT_RGBA, 32);

        let serial = if cfg.alerts.serial_enabled {
            match SerialBridge::start(&cfg.serial, &cfg.led) {
                Ok(s) => Some(s),
                Err(e) => {
                    eprintln!("[提醒] 串口通道初始化失败，已跳过: {}", e);
                    None
                }
            }
        } else {
            None
        };

        let wechat_running = wechat::wechat_running(&cfg.process_list());

        STATE.with(|s| {
            *s.borrow_mut() = Some(AppState {
                cfg_path: cfg_path.clone(),
                cfg_mtime: file_mtime(&cfg_path),
                cfg: cfg.clone(),
                hwnd,
                shell_msg,
                taskbar_msg,
                tray_added: false,
                icon_idle,
                icon_alert,
                serial,
                reminder: Reminder::new(),
                wechat_running,
                last_proc_check: Some(Instant::now()),
                last_alert_text: String::new(),
                tray_alert: false,
                tray_tip: String::new(),
                win_event_hook: 0,
            });
        });
        STATE.with(|s| {
            if let Some(st) = s.borrow_mut().as_mut() {
                st.refresh_tray();
                publish_live(st);
            }
        });

        // 监听微信进程新出现的置顶浮窗（消息预览卡片）
        let hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            0,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        STATE.with(|s| {
            if let Some(st) = s.borrow_mut().as_mut() {
                st.win_event_hook = hook;
            }
        });

        SetTimer(hwnd, TIMER_ID, TIMER_MS, None);

        println!("[配置] 已加载 {}", cfg_path.display());
        println!(
            "[监听] 微信进程: {} | 任务栏闪动监听: {} | 消息浮窗监听: {}",
            cfg.watch.processes,
            if shell_ok { "已注册" } else { "注册失败（仅监听消息浮窗）" },
            if cfg.watch.popup_detect { "开启" } else { "关闭" }
        );
        println!(
            "[灯带] 串口: {} | 灯珠 {} | 新消息灯效 {} | 有提醒灯效 {}",
            if cfg.serial.port.trim().is_empty() {
                "(未配置)"
            } else {
                cfg.serial.port.trim()
            },
            cfg.led.count,
            cfg.led.effect_new,
            cfg.led.effect_task
        );

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}
