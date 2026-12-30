//! 程序内设置界面（不依赖浏览器，也没有本地 HTTP 服务）
//!
//! Windows 原生 Win32 设置窗口。托盘菜单「打开设置」或命令行
//! `wechat-light.exe --settings` 都会打开它；保存后写回 config.toml，
//! 运行中的主循环检测到文件变化后自动热加载。

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::{
    acquire_single_instance, hide_console_if_owned, notify_already_running, open_settings_window,
    run_settings,
};
