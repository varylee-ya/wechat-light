//! 微信进程识别与定位（只读，不注入、不访问微信数据）
//!
//! - 进程名：微信 4.x 为 Weixin.exe，3.x 为 WeChat.exe（可由配置 watch.processes 覆盖）
//! - 窗口归属：GetWindowThreadProcessId + QueryFullProcessImageNameW 取映像文件名
//! - 定位程序：注册表安装路径 / 卸载信息 / 运行中进程 / 常见安装目录；找不到时弹窗让用户手动选择
//! - 启动程序：ShellExecuteW 启动微信（等价于双击 Weixin.exe）

#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, HWND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
};
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
#[cfg(windows)]
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
#[cfg(windows)]
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::ShellExecuteW;
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, MessageBoxW, IDYES, MB_ICONQUESTION, MB_ICONWARNING, MB_OK,
    MB_SETFOREGROUND, MB_YESNO, SW_SHOWNORMAL,
};

/// 判断进程名（不含路径、忽略大小写）是否在监听列表中
fn name_matches(exe_name: &str, names: &[String]) -> bool {
    let n = exe_name.trim().to_ascii_lowercase();
    names.iter().any(|x| x == &n)
}

/// 是否为微信主程序文件名（Weixin.exe / WeChat.exe，忽略大小写）
fn is_wechat_exe_name(name: &str) -> bool {
    let n = name.trim().trim_matches('"').to_ascii_lowercase();
    n == "weixin.exe" || n == "wechat.exe"
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 取进程完整映像路径；进程不存在或无权限时返回 None
#[cfg(windows)]
fn process_full_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// 取进程映像文件名（不含路径）；进程不存在或无权限时返回 None
#[cfg(windows)]
pub fn process_exe_name(pid: u32) -> Option<String> {
    let full = process_full_path(pid)?;
    let file = full.rsplit(|c| c == '\\' || c == '/').next().unwrap_or(&full);
    Some(file.to_string())
}

/// 窗口所属进程是否为微信
#[cfg(windows)]
pub fn is_wechat_hwnd(hwnd: HWND, names: &[String]) -> bool {
    if hwnd == 0 {
        return false;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == 0 {
        return false;
    }
    match process_exe_name(pid) {
        Some(name) => name_matches(&name, names),
        None => false,
    }
}

/// 当前是否有微信进程在运行（进程快照枚举）
#[cfg(windows)]
pub fn wechat_running(names: &[String]) -> bool {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == 0 || snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return false;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut ok = Process32FirstW(snap, &mut pe);
        while ok != 0 {
            let end = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
            let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
            if name_matches(&name, names) {
                found = true;
                break;
            }
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
        found
    }
}

// ───────────────────────── 定位微信程序 ─────────────────────────

/// 展开 %VAR% 形式的环境变量；无 % 或展开失败时原样返回
#[cfg(windows)]
fn expand_env(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    unsafe {
        let src = wide(s);
        let mut buf = vec![0u16; 1024];
        let n = ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
        if n == 0 || n as usize > buf.len() {
            return s.to_string();
        }
        String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)])
    }
}

/// 读取注册表字符串值（value 为 None 表示读默认值）
#[cfg(windows)]
fn reg_read_string(root: HKEY, subkey: &str, value: Option<&str>) -> Option<String> {
    unsafe {
        let sk = wide(subkey);
        let mut hkey: HKEY = 0;
        if RegOpenKeyExW(root, sk.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return None;
        }
        let vname = value.map(wide);
        let vptr = match &vname {
            Some(v) => v.as_ptr(),
            None => std::ptr::null(),
        };
        let mut ty: REG_VALUE_TYPE = 0;
        let mut len: u32 = 0;
        let mut out: Option<String> = None;
        let mut rc = RegQueryValueExW(
            hkey,
            vptr,
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        );
        if rc == ERROR_SUCCESS && len > 0 && (ty == REG_SZ || ty == REG_EXPAND_SZ) {
            let mut buf = vec![0u8; len as usize + 2];
            rc = RegQueryValueExW(hkey, vptr, std::ptr::null(), &mut ty, buf.as_mut_ptr(), &mut len);
            if rc == ERROR_SUCCESS {
                let units: Vec<u16> = buf[..len as usize]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
                let s = String::from_utf16_lossy(&units[..end]);
                if !s.trim().is_empty() {
                    out = Some(s);
                }
            }
        }
        RegCloseKey(hkey);
        out
    }
}

/// 安装目录 -> 目录下的 Weixin.exe / WeChat.exe（存在才返回）
#[cfg(windows)]
fn candidate_in_dir(dir: &Path) -> Option<PathBuf> {
    for exe in ["Weixin.exe", "WeChat.exe"] {
        let p = dir.join(exe);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 解析注册表里的路径：去引号、去 ",0" 图标序号、展开环境变量
#[cfg(windows)]
fn clean_reg_path(raw: &str) -> String {
    let s = raw.trim();
    let s = if let Some(rest) = s.strip_prefix('"') {
        match rest.find('"') {
            Some(i) => &rest[..i],
            None => rest,
        }
    } else {
        s
    };
    let s = match s.rfind(',') {
        Some(i) if s[i + 1..].trim().parse::<i32>().is_ok() => &s[..i],
        _ => s,
    };
    expand_env(s.trim())
}

#[cfg(windows)]
fn path_is_wechat_exe(p: &Path) -> bool {
    p.file_name()
        .map(|n| is_wechat_exe_name(&n.to_string_lossy()))
        .unwrap_or(false)
}

/// 来源 1：注册表安装路径（HKCU/HKLM 的 Tencent\Weixin、Tencent\WeChat 及 WOW6432Node）
#[cfg(windows)]
fn registry_candidates() -> Vec<PathBuf> {
    const SUBS: [&str; 4] = [
        "Software\\Tencent\\Weixin",
        "Software\\Tencent\\WeChat",
        "Software\\WOW6432Node\\Tencent\\Weixin",
        "Software\\WOW6432Node\\Tencent\\WeChat",
    ];
    let mut out = Vec::new();
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for sub in SUBS {
            for value in [Some("InstallPath"), Some("InstallDir"), None] {
                let Some(raw) = reg_read_string(root, sub, value) else {
                    continue;
                };
                let p = PathBuf::from(clean_reg_path(&raw));
                if p.is_file() && path_is_wechat_exe(&p) {
                    out.push(p);
                } else if let Some(c) = candidate_in_dir(&p) {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// 来源 2：控制面板卸载信息（DisplayName 含 微信/Weixin/WeChat，排除企业微信/WeCom）
#[cfg(windows)]
fn uninstall_candidates() -> Vec<PathBuf> {
    const BASES: [&str; 2] = [
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ];
    let mut out = Vec::new();
    unsafe {
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            for base in BASES {
                let wb = wide(base);
                let mut hkey: HKEY = 0;
                if RegOpenKeyExW(root, wb.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
                    continue;
                }
                let mut idx = 0u32;
                loop {
                    let mut name = [0u16; 256];
                    let mut nlen = name.len() as u32;
                    let rc = RegEnumKeyExW(
                        hkey,
                        idx,
                        name.as_mut_ptr(),
                        &mut nlen,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    if rc != ERROR_SUCCESS || rc == ERROR_NO_MORE_ITEMS {
                        break;
                    }
                    idx += 1;
                    let sub = format!("{}\\{}", base, String::from_utf16_lossy(&name[..nlen as usize]));
                    let display = reg_read_string(root, &sub, Some("DisplayName")).unwrap_or_default();
                    let low = display.to_ascii_lowercase();
                    let is_wx = display.contains("微信") || low.contains("weixin") || low.contains("wechat");
                    let is_other = display.contains("企业微信")
                        || low.contains("wecom")
                        || low.contains("wxwork")
                        || low.contains("wechat work");
                    if !is_wx || is_other {
                        continue;
                    }
                    if let Some(icon) = reg_read_string(root, &sub, Some("DisplayIcon")) {
                        let p = PathBuf::from(clean_reg_path(&icon));
                        if p.is_file() && path_is_wechat_exe(&p) {
                            out.push(p);
                        }
                    }
                    if let Some(loc) = reg_read_string(root, &sub, Some("InstallLocation")) {
                        let dir = PathBuf::from(clean_reg_path(&loc));
                        if let Some(c) = candidate_in_dir(&dir) {
                            out.push(c);
                        }
                    }
                }
                RegCloseKey(hkey);
            }
        }
    }
    out
}

/// 来源 3：已经在运行的微信进程（取其完整路径）
#[cfg(windows)]
fn running_process_candidates(names: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == 0 || snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return out;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut pe);
        while ok != 0 {
            let end = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
            let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
            if is_wechat_exe_name(&name) || name_matches(&name, names) {
                if let Some(full) = process_full_path(pe.th32ProcessID) {
                    let p = PathBuf::from(full);
                    if p.is_file() && path_is_wechat_exe(&p) {
                        out.push(p);
                    }
                }
            }
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
    }
    out
}

/// 来源 4：常见安装目录
#[cfg(windows)]
fn common_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        let Ok(base) = std::env::var(var) else {
            continue;
        };
        if base.trim().is_empty() {
            continue;
        }
        let base = PathBuf::from(base);
        for sub in [
            "Tencent\\Weixin",
            "Tencent\\WeChat",
            "Programs\\Tencent\\Weixin",
            "Programs\\Tencent\\WeChat",
        ] {
            if let Some(c) = candidate_in_dir(&base.join(sub)) {
                out.push(c);
            }
        }
    }
    out
}

/// 自动查找微信程序位置：注册表安装路径 → 卸载信息 → 运行中进程 → 常见安装目录
#[cfg(windows)]
pub fn locate_wechat(names: &[String]) -> Option<PathBuf> {
    registry_candidates()
        .into_iter()
        .chain(uninstall_candidates())
        .chain(running_process_candidates(names))
        .chain(common_candidates())
        .find(|p| p.is_file())
}

/// 弹出「打开文件」对话框，让用户手动选择微信程序（Weixin.exe / WeChat.exe）
#[cfg(windows)]
fn pick_wechat_exe() -> Option<PathBuf> {
    unsafe {
        // 过滤器为「说明\0通配符\0…\0\0」
        let filter: Vec<u16> = "微信程序 (Weixin.exe;WeChat.exe)\0Weixin.exe;WeChat.exe\0所有程序 (*.exe)\0*.exe\0\0"
            .encode_utf16()
            .collect();
        let title = wide("选择微信程序（Weixin.exe 或 WeChat.exe）");
        let mut file = vec![0u16; 1024];
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = 0;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = file.as_mut_ptr();
        ofn.nMaxFile = file.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_HIDEREADONLY
            | OFN_NOCHANGEDIR;
        if GetOpenFileNameW(&mut ofn) == 0 {
            return None;
        }
        let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
        let s = String::from_utf16_lossy(&file[..end]);
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }
}

/// 未自动找到微信时：弹窗询问是否手动定位，弹出文件对话框让用户选择并校验文件名
#[cfg(windows)]
pub fn prompt_locate_wechat() -> Option<PathBuf> {
    let cap = wide("微信灯带提醒");
    let text = wide(
        "未能自动找到微信程序（Weixin.exe / WeChat.exe）。\n\n是否手动定位微信程序？\n（选择取消则本次不自动启动微信，下次启动会再次提示）",
    );
    let r = unsafe {
        MessageBoxW(
            0,
            text.as_ptr(),
            cap.as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
        )
    };
    if r != IDYES {
        return None;
    }
    let Some(p) = pick_wechat_exe() else {
        return None;
    };
    if !path_is_wechat_exe(&p) {
        let msg = wide(
            "所选文件不是微信程序（文件名应为 Weixin.exe 或 WeChat.exe）。\n\n本次不启用自动启动微信功能；可在配置文件的 [watch] wechat_path 中手动填写正确路径。",
        );
        unsafe {
            MessageBoxW(0, msg.as_ptr(), cap.as_ptr(), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND);
        }
        return None;
    }
    Some(p)
}

// ───────────────────────── 启动微信 / 提示框 ─────────────────────────

/// 启动微信（等价于双击 Weixin.exe），失败时返回原因
#[cfg(windows)]
pub fn launch_wechat(path: &Path) -> Result<(), String> {
    let op = wide("open");
    let file = wide(&path.to_string_lossy());
    let dir = path.parent().map(|d| wide(&d.to_string_lossy()));
    let dir_ptr = match &dir {
        Some(d) => d.as_ptr(),
        None => std::ptr::null(),
    };
    unsafe {
        let h = ShellExecuteW(0, op.as_ptr(), file.as_ptr(), std::ptr::null(), dir_ptr, SW_SHOWNORMAL);
        if h as isize > 32 {
            Ok(())
        } else {
            Err(format!("ShellExecuteW 返回 {}", h as isize))
        }
    }
}

/// 启动阶段的警告提示框（置顶，不阻塞其他逻辑）
#[cfg(windows)]
pub fn warn_box(text: &str) {
    let t = wide(text);
    let c = wide("微信灯带提醒");
    unsafe {
        MessageBoxW(0, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND);
    }
}

// ───────────────────────── 非 Windows 占位 ─────────────────────────

#[cfg(not(windows))]
pub fn is_wechat_hwnd(_hwnd: usize, _names: &[String]) -> bool {
    false
}

#[cfg(not(windows))]
pub fn wechat_running(_names: &[String]) -> bool {
    false
}

#[cfg(not(windows))]
pub fn locate_wechat(_names: &[String]) -> Option<std::path::PathBuf> {
    None
}

#[cfg(not(windows))]
pub fn prompt_locate_wechat() -> Option<std::path::PathBuf> {
    None
}

#[cfg(not(windows))]
pub fn launch_wechat(_path: &std::path::Path) -> Result<(), String> {
    Err("仅支持 Windows".to_string())
}

#[cfg(not(windows))]
pub fn warn_box(text: &str) {
    eprintln!("{}", text);
}
