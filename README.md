# 微信灯带提醒（wechat-light）

监听 PC 版微信的新消息提醒事件，有新消息时通过 ESP32-C3 控制的 WS2812 灯带闪烁/流动提醒。Rust 编写，**单个 exe（约 780 KB）**，无控制台窗口，托盘常驻。

- 检测方式**只读**：只接收 Windows 系统广播，不注入微信进程、不读取微信数据库/聊天记录。
- 串口协议、灯效清单、设置界面风格沿用「核心平台审核提醒」：**ESP32 端直接沿用已烧录的固件即可，无需重新烧录**（数据脚 GPIO4，115200 波特率）。

---

## 一、快速开始

1. 把 ESP32-C3 灯带通过 USB 接到电脑，在设备管理器里确认串口号（例如 `COM9`）。
2. 如串口号不是 `COM9`，修改 `dist/config.toml` 中的 `[serial] port`，或在设置窗口里选择。
3. 双击 `dist/wechat-light.exe` 启动：出现托盘图标即表示正在后台监听。
   - **首次启动**会自动查找微信程序位置（`Weixin.exe` / `WeChat.exe`）并写入 `config.toml` 的 `[watch] wechat_path`；找不到时会弹窗询问，确认后弹出文件选择框让你手动定位。
   - 启动时若检测到微信没有运行，会自动启动微信（`[watch] auto_launch = true` 时，默认开启）。
4. 右键托盘图标：
   - **打开设置**（左键双击同样打开）
   - **测试提醒**（按当前配置模拟一次新消息提醒，用于确认灯带正常）
   - **清除提醒**（空闲时为灰色）
   - **退出**
5. 登录微信，收到新消息时灯带按「新消息灯效」播放，随后转为「有提醒灯效」常亮；切到微信窗口查看后自动清除（恢复全黑）。

> 首次使用建议先在设置里点「测试提醒」或运行 `wechat-light.exe --test`，确认灯带能亮。

## 二、命令行参数

| 参数 | 说明 |
| --- | --- |
| 无参数 | 后台常驻，托盘图标；只允许一个实例 |
| `--settings` | 只打开设置窗口，关闭即退出（不占用单实例锁，可与常驻进程并存） |
| `--test` | 通过串口发一次新消息灯效，5 秒后清除（不进入监听） |
| `--config <路径>` | 指定配置文件，默认是 exe 同目录的 `config.toml`（不存在时自动生成） |
| `--help` | 用法说明 |

## 三、启动流程

1. **定位微信程序**：`watch.wechat_path` 为空或指向的文件不存在时自动查找，顺序为：
   1. 注册表安装路径：`HKCU` / `HKLM` 下 `Software\Tencent\Weixin`、`Software\Tencent\WeChat`（含 `WOW6432Node`）的 `InstallPath`、`InstallDir`、默认值；
   2. 控制面板卸载信息：`DisplayName` 含「微信 / Weixin / WeChat」的项（排除企业微信 / WeCom / WXWork），取 `DisplayIcon`、`InstallLocation`；
   3. 已在运行的微信进程（取其完整路径）；
   4. 常见安装目录：`%ProgramFiles%`、`%ProgramFiles(x86)%`、`%LOCALAPPDATA%` 下的 `Tencent\Weixin`、`Tencent\WeChat`、`Programs\Tencent\...`。

   找到后把路径写回 `config.toml`（若文件名不在 `watch.processes` 中会一并补上），日志打印 `[启动] 已定位微信: <路径>`。
   全部失败时弹窗询问是否手动定位：确认后弹出文件选择框，选择 `Weixin.exe` / `WeChat.exe`；取消或选错文件则本次不自动启动微信（下次启动会再次提示），监听功能不受影响，手动打开微信即可。
2. **按需启动微信**：`watch.auto_launch = true`（默认）且微信进程不存在时，用 `ShellExecuteW` 启动 `wechat_path` 指向的程序（等价于双击微信）；启动失败会弹窗提示。关闭自动启动请设 `auto_launch = false`。
3. 之后才进入监听：注册 Shell Hook、消息浮窗钩子、串口桥和托盘图标。

> `--settings`、`--test` 模式不会触发「定位 / 启动微信」。

## 四、检测与状态机

### 1. 哪些情况算「有新消息」

| 来源 | 说明 |
| --- | --- |
| 任务栏闪动 `HSHELL_FLASH` | 通过 `RegisterShellHookWindow` 接收系统广播；按窗口所属进程映像名匹配 `Weixin.exe` / `WeChat.exe`（不区分大小写） |
| 消息浮窗 | `SetWinEventHook(EVENT_OBJECT_SHOW)` 监听：微信进程新出现的置顶小浮窗（宽 ≤ 560、高 ≤ 420 的可见 `WS_EX_TOPMOST` 工具窗口，且前台不是微信）——覆盖微信隐藏到托盘、没有任务栏按钮的情况（可在配置中关闭 `popup_detect`） |

### 2. 什么时候清除提醒

- 微信窗口被激活（`HSHELL_WINDOWACTIVATED`，切到前台查看）；
- 超过 `auto_clear_secs`（默认 300 秒）无人查看自动清除；
- 托盘菜单「清除提醒」；
- 微信进程退出（每 2 秒检查一次进程，微信未运行时托盘提示「微信未运行」，启动后自动开始监听）。

### 3. 防抖与计数

- `debounce_ms` 默认 3000：一次新消息任务栏会连续闪动多次，间隔内的闪动合并为一次。
- 同一轮提醒未清除时，10 秒内再次出现的事件只刷新计时、不重复计数、不重播灯效。
- 一轮提醒被清除后，下一次事件开始新一轮计数（从 1 开始）。

### 4. 灯带状态

```
空闲 ──新消息──▶ 新消息灯效 NEW:<次数>:<effect_new>（默认 rainbow，持续 new_effect_secs=15 秒）
                      │
                      ▼
                有提醒待查看 TASK:<次数>:<effect_task>（默认 breath，常亮直到清除）
                      │
                 清除（CLEAR）──▶ 空闲（全黑）
```

## 五、配置文件 `config.toml`

```toml
[watch]
processes = "Weixin.exe,WeChat.exe"  # 监听的微信进程名，逗号/分号/空格分隔
wechat_path = ""                     # 微信程序路径，首次启动自动查找并写回；找不到会弹窗手动定位
auto_launch = true                   # 启动时若微信未运行则自动启动微信
debounce_ms = 3000                   # 闪动防抖（毫秒）
popup_detect = true                  # 同时监听微信消息浮窗
new_effect_secs = 15                 # 新消息灯效持续秒数，之后切为有提醒灯效
auto_clear_secs = 300                # 无人查看自动清除秒数

[alerts]
serial_enabled = true                # 串口灯带提醒
tray_enabled = true                  # 托盘图标高亮（有新消息时变红）

[serial]
port = "COM9"                        # 串口号
baud_rate = 115200
reconnect_interval_secs = 5          # 断线重连间隔（秒）

[led]
count = 12                           # 灯珠数量
effect_new = "rainbow"               # 新消息灯效
effect_task = "breath"               # 有提醒灯效
task_color = "255,0,0"               # 有提醒颜色 R,G,B
new_color = "255,160,0"              # 新消息颜色 R,G,B
step_delay_ms = 60                   # 帧间隔（毫秒），越小动画越快
brightness = 70                      # 亮度 0-255

[ui]
hide_window = false                  # 启动后隐藏控制台窗口（只保留托盘图标）
autostart = false                    # 开机自动启动（写入 HKCU\...\Run，值名 WechatLight）
```

- 保存设置窗口后写入 `config.toml`，常驻进程检测到文件变化会自动重新加载并重连串口、补发当前灯效，**无需重启**。
- 手动编辑 `config.toml` 保存后同样触发热加载。

### 可用灯效（18 种）

| 名称 | 中文 | 名称 | 中文 |
| --- | --- | --- | --- |
| rainbow | 彩虹流动 | comet | 彗星拖尾 |
| rainbow_chase | 彩虹追逐 | breath | 呼吸 |
| rainbow_comet | 彩虹彗星 | pulse | 脉冲 |
| gradient | 渐变流动 | chase | 追逐 |
| confetti | 彩纸飞舞 | blink | 闪烁 |
| random | 随机闪烁 | sparkle | 星光闪烁 |
| rainbow_solid | 彩虹常亮 | solid | 单色常亮 |
| rainbow_sparkle | 彩虹星光 | stack | 堆叠 |
| rainbow_blink | 彩虹闪烁 | off | 关闭 |

## 六、串口协议（与 ESP32 固件 `esp32/main.py` 一致）

PC → ESP32（每行一条，`\n` 结尾）：

| 指令 | 含义 |
| --- | --- |
| `PING` | 心跳，每 5 秒一次 |
| `CFG:<count>:<speed>:<brightness>:<taskRGB>:<newRGB>` | 下发灯带参数（连接/重连及预览前发送） |
| `NEW:<count>:<effect>` | 新消息灯效 |
| `TASK:<count>:<effect>` | 有提醒灯效 |
| `TEST:<effect>:<new\|task>` | 预览灯效，4 秒后固件自动恢复原灯效 |
| `CLEAR` / `OFF` | 清除/熄灭 |

ESP32 → PC：`OK:<msg>`（如 `OK:PONG`、`OK:CFG`、`OK:NEW`、`OK:TEST`）、`READY`。
固件连续 60 秒收不到任何指令会自动全黑（PC 端异常退出时的兜底）。

## 七、构建

需要 Rust（MSVC 工具链）：

```bash
cargo build --release
cp target/release/wechat-light.exe dist/wechat-light.exe
python scripts/embed_icon.py        # 把 assets/icon.ico 注入 exe 资源（资源管理器/窗口图标）
```

- `Cargo.toml` 的 release 配置为体积优化：`opt-level="z"`、`lto=true`、`codegen-units=1`、`panic="abort"`、`strip=true`。
- 图标由 `scripts/gen_icon.py` 生成（微信绿底 + 铃铛），输出 `assets/icon.ico`、`icon.png`、`tray_idle.rgba`、`tray_alert.rgba`（托盘图标位图）。

## 八、目录结构

```
wechat-light/
├─ dist/
│  ├─ wechat-light.exe     # 成品（单文件，已内嵌图标）
│  └─ config.toml          # 默认配置（放在 exe 同目录）
├─ src/
│  ├─ main.rs              # 参数解析、单实例、开机启动同步、模式分发
│  ├─ app.rs               # 托盘 + 宿主窗口、Shell Hook、WinEvent 钩子、定时器、状态机驱动
│  ├─ state.rs             # 提醒状态机（防抖、计数、自动清除）
│  ├─ wechat.rs            # 微信进程识别（映像名匹配、进程快照）、程序定位（注册表/卸载信息/常见目录/手动选择）、启动微信
│  ├─ serial.rs            # 串口桥：连接/重连、心跳、CFG/NEW/TASK/CLEAR/预览
│  ├─ config.rs            # 配置读写、默认值、校验、灯效表
│  ├─ live.rs              # 界面/托盘共享的运行状态
│  ├─ autostart.rs         # 开机自启注册表同步
│  └─ ui/win.rs            # 原生 Win32 设置窗口（DPI 自适应、自绘颜色条、灯效预览）
├─ assets/                 # 图标与托盘位图
└─ scripts/                # 图标生成与资源注入
```

## 九、已知说明与限制

- 只读监听：不读取聊天内容、不注入微信进程，微信升级后若窗口结构变化可能影响「浮窗」识别（任务栏闪动通道不受影响）。
- 微信完全退出时无提醒（托盘提示「微信未运行」）；微信登录后自动恢复监听。
- 系统锁屏状态下任务栏闪动事件不会被派发，此时不会触发提醒；解锁后恢复正常。
- 浮窗尺寸阈值（宽 ≤ 560、高 ≤ 420）写在 `src/app.rs` 中，如遇新版微信浮窗尺寸变化可调整。
- 微信路径（`watch.wechat_path`）和「启动时自动启动微信」（`watch.auto_launch`）目前只在 `config.toml` 中配置，设置窗口里没有对应控件；在设置窗口保存其他项时会原样保留这两项。
- 作者：延安市养老保险经办处 李异，问题与建议请微信 varylee。
