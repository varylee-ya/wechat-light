//! 配置定义、加载与保存
//!
//! 默认配置文件为可执行文件同目录下的 config.toml。
//! 首次运行若不存在会自动写出一份默认配置；之后可通过程序内置的设置窗口
//! （托盘菜单「打开设置」或命令行 `--settings`）修改，也可直接编辑文件。
//! 运行中的主程序检测到文件变化后自动热加载。

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 支持的灯带灯效（名称 -> 中文说明）。名称需与 ESP32 固件保持一致。
pub const EFFECTS: &[(&str, &str)] = &[
    ("rainbow", "彩虹流动"),
    ("rainbow_chase", "彩虹跑马灯"),
    ("rainbow_comet", "彩虹流星"),
    ("gradient", "双色渐变流动"),
    ("confetti", "随机彩纸"),
    ("random", "随机彩色"),
    ("rainbow_solid", "随机彩色常亮"),
    ("rainbow_sparkle", "随机彩色星光闪烁"),
    ("rainbow_blink", "随机彩色闪烁"),
    ("comet", "流星拖尾"),
    ("breath", "呼吸"),
    ("pulse", "脉冲波浪"),
    ("chase", "跑马灯"),
    ("blink", "闪烁"),
    ("sparkle", "星光闪烁"),
    ("solid", "常亮"),
    ("stack", "计数条"),
    ("off", "熄灭"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 微信提醒监听
    pub watch: WatchConfig,
    /// 提醒通道开关
    pub alerts: AlertsConfig,
    /// ESP32 串口
    pub serial: SerialConfig,
    /// 灯带参数
    pub led: LedConfig,
    /// 程序界面相关（启动后是否隐藏控制台窗口、是否开机启动）
    pub ui: UiConfig,
    /// 配置文件所在目录，用于解析相对路径（不写入配置文件）
    #[serde(skip)]
    pub base_dir: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            watch: WatchConfig::default(),
            alerts: AlertsConfig::default(),
            serial: SerialConfig::default(),
            led: LedConfig::default(),
            ui: UiConfig::default(),
            base_dir: PathBuf::from("."),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchConfig {
    /// 监听的微信进程名（逗号分隔，不区分大小写）：微信 4.x 为 Weixin.exe，3.x 为 WeChat.exe
    pub processes: String,
    /// 微信程序完整路径（如 C:\Program Files\Tencent\Weixin\Weixin.exe）。
    /// 为空或文件不存在时，程序启动时自动查找，找到后写回本项；找不到则提示用户手动定位
    pub wechat_path: String,
    /// 程序启动时若微信未运行，则自动启动微信（需已定位微信程序）
    pub auto_launch: bool,
    /// 防抖间隔（毫秒）：同一次消息触发的多次任务栏闪动广播只提醒一次（建议 2000~5000）
    pub debounce_ms: u64,
    /// 同时监听微信消息浮窗（微信隐藏在托盘、没有任务栏按钮时仍能提醒）
    pub popup_detect: bool,
    /// 新消息灯效持续（秒），到时切换到「有提醒灯效」；0 = 不切换
    pub new_effect_secs: u64,
    /// 无新提醒自动清除（秒）；0 = 不自动清除（切回微信或托盘「清除提醒」时清除）
    pub auto_clear_secs: u64,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            processes: "Weixin.exe,WeChat.exe".to_string(),
            wechat_path: String::new(),
            auto_launch: true,
            debounce_ms: 3000,
            popup_detect: true,
            new_effect_secs: 15,
            auto_clear_secs: 300,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertsConfig {
    /// ESP32 灯带提醒
    pub serial_enabled: bool,
    /// 有新消息时托盘图标高亮
    pub tray_enabled: bool,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            serial_enabled: true,
            tray_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// 启动后隐藏程序自身的控制台窗口（只保留托盘图标）
    pub hide_window: bool,
    /// 开机自动启动（登录系统后自动运行本程序）
    pub autostart: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            hide_window: true,
            autostart: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialConfig {
    /// 串口设备名。Windows 如 COM3
    pub port: String,
    pub baud_rate: u32,
    /// 串口重连间隔（秒）
    pub reconnect_interval_secs: u64,
}

impl Default for SerialConfig {
    fn default() -> Self {
        Self {
            port: String::new(),
            baud_rate: 115_200,
            reconnect_interval_secs: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LedConfig {
    /// 灯珠数量（20cm / 60 颗每米 = 12 颗）
    pub count: usize,
    /// 新消息时的灯效
    pub effect_new: String,
    /// 有提醒待查看（非新增时刻）的灯效
    pub effect_task: String,
    /// 有提醒时的颜色 "R,G,B"，每通道 0-255
    pub task_color: String,
    /// 新消息时的颜色 "R,G,B"
    pub new_color: String,
    /// 动画帧间隔（毫秒），越小越快
    pub step_delay_ms: u64,
    /// 整体亮度 0-100
    pub brightness: u8,
}

impl Default for LedConfig {
    fn default() -> Self {
        Self {
            count: 12,
            effect_new: "rainbow".to_string(),
            effect_task: "breath".to_string(),
            task_color: "255,0,0".to_string(),
            new_color: "255,160,0".to_string(),
            step_delay_ms: 60,
            brightness: 70,
        }
    }
}

impl Config {
    /// 从指定路径加载，并把配置所在目录记为 base_dir
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读取配置文件失败: {}", path.display()))?;
        let mut cfg: Config = toml::from_str(&text)
            .with_context(|| format!("解析配置文件失败: {}", path.display()))?;
        cfg.base_dir = path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        cfg.validate()?;
        Ok(cfg)
    }

    /// 加载配置；文件不存在时写出默认配置并返回
    pub fn load_or_create(path: &Path) -> Result<Self> {
        if !path.exists() {
            let cfg = Config {
                base_dir: path
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| PathBuf::from(".")),
                ..Config::default()
            };
            if let Some(dir) = path.parent() {
                if !dir.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(dir);
                }
            }
            cfg.save(path)?;
            println!("[配置] 未找到配置文件，已生成默认配置: {}", path.display());
            return Ok(cfg);
        }
        Config::load(path)
    }

    /// 写回配置文件（设置窗口保存时调用）
    pub fn save(&self, path: &Path) -> Result<()> {
        let body = toml::to_string(self).context("序列化配置失败")?;
        let text = format!(
            "# 微信灯带提醒配置文件\n# 可通过程序内置设置窗口修改，也可手动编辑后重启/等待自动热加载\n\n{}",
            body
        );
        std::fs::write(path, text)
            .with_context(|| format!("写入配置文件失败: {}", path.display()))
    }

    /// 校验关键字段
    pub fn validate(&self) -> Result<()> {
        if self.process_list().is_empty() {
            return Err(anyhow!("watch.processes 不能为空（如 Weixin.exe,WeChat.exe）"));
        }
        if self.watch.new_effect_secs > 3600 {
            return Err(anyhow!("watch.new_effect_secs 不能超过 3600 秒"));
        }
        if self.watch.auto_clear_secs > 86400 {
            return Err(anyhow!("watch.auto_clear_secs 不能超过 86400 秒"));
        }
        if self.led.count == 0 || self.led.count > 300 {
            return Err(anyhow!("led.count 需在 1~300 之间"));
        }
        if self.led.step_delay_ms < 10 || self.led.step_delay_ms > 2000 {
            return Err(anyhow!("led.step_delay_ms 需在 10~2000 之间"));
        }
        if self.led.brightness > 100 {
            return Err(anyhow!("led.brightness 需在 0~100 之间"));
        }
        Ok(())
    }

    /// 监听进程名列表（去空白、统一小写）
    pub fn process_list(&self) -> Vec<String> {
        self.watch
            .processes
            .split(|c: char| c == ',' || c == '，' || c == ';' || c == '；' || c.is_whitespace())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// 默认配置文件路径：可执行文件同目录下的 config.toml
    pub fn default_path() -> PathBuf {
        exe_dir().join("config.toml")
    }

}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}
