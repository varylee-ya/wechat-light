//! 微信灯带提醒 - 主程序
//!
//! 用法：
//!   wechat-light.exe                后台常驻（Windows 下显示托盘图标）
//!   wechat-light.exe --settings     打开设置窗口（程序内原生界面）
//!   wechat-light.exe --test         直接通过串口测试一次灯带提醒（5 秒后自动清除）
//!   wechat-light.exe --config <路径> 指定配置文件
//!
//! 流程：Shell Hook 监听微信提醒事件 -> 状态机 -> 串口下发灯效到 ESP32-C3 灯带。

mod app;
mod autostart;
mod config;
mod live;
mod serial;
mod state;
mod ui;
mod wechat;

use anyhow::{anyhow, Context, Result};
use config::Config;
use std::path::PathBuf;

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Args {
    config: Option<PathBuf>,
    settings: bool,
    test: bool,
    help: bool,
}

fn parse_args() -> Result<Args> {
    let mut args = Args {
        config: None,
        settings: false,
        test: false,
        help: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--settings" => args.settings = true,
            "--test" => args.test = true,
            "-h" | "--help" => args.help = true,
            "--config" => {
                let v = it.next().context("--config 需要指定配置文件路径")?;
                args.config = Some(PathBuf::from(v));
            }
            other if other.starts_with("--config=") => {
                args.config = Some(PathBuf::from(&other["--config=".len()..]));
            }
            other => return Err(anyhow!("未知参数: {}（使用 --help 查看用法）", other)),
        }
    }
    Ok(args)
}

fn print_help() {
    println!("微信灯带提醒 v{}", VERSION);
    println!("用法:");
    println!("  wechat-light.exe                    后台常驻（Windows 显示托盘图标）");
    println!("  wechat-light.exe --settings         打开设置窗口");
    println!("  wechat-light.exe --test             通过串口测试一次灯带提醒（5 秒后自动清除）");
    println!("  wechat-light.exe --config <路径>    指定配置文件（默认：程序同目录 config.toml）");
}

fn main() -> Result<()> {
    let args = parse_args()?;
    if args.help {
        print_help();
        return Ok(());
    }

    let cfg_path = args.config.clone().unwrap_or_else(Config::default_path);
    let cfg = Config::load_or_create(&cfg_path)?;

    // 单实例保护：正常常驻模式只允许运行一个实例；--settings / --test / --help 不占用实例锁
    if !args.settings && !args.test && !args.help && !ui::acquire_single_instance() {
        println!("[启动] 程序已在运行，本次启动已退出（只允许一个实例）");
        ui::notify_already_running();
        return Ok(());
    }

    // 开机自动启动：按配置同步系统启动项（程序移动位置后自动更新路径）。
    // --settings 只在保存设置时同步，--test / --help 不改动系统设置。
    if !args.settings && !args.test && !args.help {
        if let Err(e) = autostart::sync_current(cfg.ui.autostart, &cfg_path) {
            eprintln!("[开机启动] 同步启动项失败: {}", e);
        }
    }

    // 按设置隐藏程序自己的控制台窗口（只保留托盘图标）。
    // 只隐藏本进程独占的控制台；从 cmd / 批处理启动时共享父窗口，不会误隐藏。
    if cfg.ui.hide_window && !args.help && !args.test {
        ui::hide_console_if_owned();
    }

    // 仅打开设置窗口：程序内原生界面，关闭窗口即退出
    if args.settings {
        ui::run_settings(cfg_path)?;
        return Ok(());
    }

    // 测试模式：直接打开串口发一次 NEW 灯效，5 秒后清除
    if args.test {
        return serial::test_once(&cfg.serial, &cfg.led, &cfg.led.effect_new);
    }

    app::run(cfg_path, cfg)
}
