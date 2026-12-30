use omenmon_core::hw::pawnio::PAWNIO_DOWNLOAD_URL;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
    OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, NOTIFYICONDATAW_0, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumThreadWindows, GWL_STYLE, GetParent,
    GetSystemMetrics, GetWindowLongW, GetWindowRect, HICON, HWND_MESSAGE, IDI_APPLICATION,
    IMAGE_ICON, IsIconic, IsWindow, LR_DEFAULTSIZE, LR_SHARED, LoadIconW, LoadImageW,
    RegisterClassW, SM_CXSMICON, SM_CXVIRTUALSCREEN, SM_CYSMICON, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW,
    WS_CAPTION,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

const BALLOON_ICON_UID: u32 = 0x4F4D_0001;
const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB rotation cap
const MIN_RESTORE_WINDOW_WIDTH: i32 = 880;
const MIN_RESTORE_WINDOW_HEIGHT: i32 = 600;

/// Resolves the default rotating log file path (`%LOCALAPPDATA%\OmenMon\logs\omenmon-gui.log`,
/// falling back to `<exe_dir>\omenmon-gui.log`).
pub fn default_gui_log_path() -> PathBuf {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        let dir = PathBuf::from(local_app_data).join("OmenMon").join("logs");
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir.join("omenmon-gui.log");
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("omenmon-gui.log")))
        .unwrap_or_else(|| PathBuf::from("omenmon-gui.log"))
}

struct RotatingFileInner {
    path: PathBuf,
    max_bytes: u64,
    file: Option<File>,
    written: u64,
}

impl RotatingFileInner {
    fn open(path: PathBuf, max_bytes: u64) -> Self {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let existing_len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok();
        Self {
            path,
            max_bytes: max_bytes.max(1024),
            file,
            written: existing_len,
        }
    }

    fn rotate_if_needed(&mut self, incoming: usize) {
        if self.written.saturating_add(incoming as u64) <= self.max_bytes {
            return;
        }
        self.file = None;
        let backup = backup_log_path(&self.path);
        let _ = std::fs::remove_file(&backup);
        let _ = std::fs::rename(&self.path, &backup);
        self.file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)
            .ok();
        self.written = 0;
    }

    fn write_bytes(&mut self, buf: &[u8]) {
        self.rotate_if_needed(buf.len());
        if let Some(ref mut f) = self.file
            && f.write_all(buf).is_ok()
        {
            self.written = self.written.saturating_add(buf.len() as u64);
        }
    }
}

fn backup_log_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".1");
    PathBuf::from(s)
}

/// Size-capped rotating file writer suitable for `tracing_subscriber::fmt().with_writer(...)`
/// so GUI builds with `#![windows_subsystem = "windows"]` preserve runtime diagnostics.
#[derive(Clone)]
pub struct RotatingLogWriter {
    inner: Arc<Mutex<RotatingFileInner>>,
}

impl RotatingLogWriter {
    pub fn new(path: PathBuf) -> Self {
        Self::with_max_bytes(path, MAX_LOG_FILE_BYTES)
    }

    pub fn with_max_bytes(path: PathBuf, max_bytes: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RotatingFileInner::open(path, max_bytes))),
        }
    }
}

pub struct RotatingLogGuard {
    inner: Arc<Mutex<RotatingFileInner>>,
}

impl Write for RotatingLogGuard {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.write_bytes(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref mut f) = guard.file {
            let _ = f.flush();
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingLogWriter {
    type Writer = RotatingLogGuard;

    fn make_writer(&'a self) -> Self::Writer {
        RotatingLogGuard {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// Finds the top-level application window (`WS_CAPTION`, no parent) owned by the current
/// UI thread via `EnumThreadWindows(GetCurrentThreadId(), ...)`.
///
/// Unlike `FindWindowW`, this never searches global desktop titles and cannot collide with
/// other applications or break if the window title changes.
pub fn find_current_thread_main_hwnd() -> Option<HWND> {
    let mut found: usize = 0;
    let tid = unsafe { GetCurrentThreadId() };
    unsafe {
        let _ = EnumThreadWindows(
            tid,
            Some(enum_thread_window_proc),
            LPARAM(&mut found as *mut usize as isize),
        );
    }
    if found != 0 {
        Some(HWND(found as *mut c_void))
    } else {
        None
    }
}

unsafe extern "system" fn enum_thread_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if hwnd.0.is_null() {
        return BOOL(1);
    }
    let has_parent = unsafe { GetParent(hwnd) }.is_ok_and(|p| !p.0.is_null());
    if has_parent {
        return BOOL(1);
    }
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    if (style & WS_CAPTION.0) != 0 {
        let out_ptr = lparam.0 as *mut usize;
        if !out_ptr.is_null() {
            unsafe {
                *out_ptr = hwnd.0 as usize;
            }
        }
        return BOOL(0); // Stop enumeration
    }
    BOOL(1)
}

/// Returns `true` if `hwnd` still refers to a live Win32 window.
pub fn is_valid_hwnd(hwnd: HWND) -> bool {
    !hwnd.0.is_null() && unsafe { IsWindow(Some(hwnd)).as_bool() }
}

/// Returns `true` when `hwnd` is a valid Win32 window that is currently minimized (`IsIconic`).
pub fn is_window_minimized(hwnd: HWND) -> bool {
    is_valid_hwnd(hwnd) && unsafe { IsIconic(hwnd).as_bool() }
}

/// Queries the current top-level window rectangle as `(x, y, width, height)` in screen pixels.
/// Returns `None` if `hwnd` is invalid, minimized, or has non-positive dimensions.
pub fn get_window_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    if !is_valid_hwnd(hwnd) || is_window_minimized(hwnd) {
        return None;
    }
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut rect).ok()?;
    }
    let width = rect.right.saturating_sub(rect.left);
    let height = rect.bottom.saturating_sub(rect.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    Some((rect.left, rect.top, width, height))
}

/// Clamps `(x, y, width, height)` against virtual screen bounds `(vx, vy, vw, vh)` so a
/// restored window is never placed off-screen after monitor disconnects or DPI changes.
pub fn clamp_window_rect_to_bounds(
    rect: (i32, i32, i32, i32),
    virtual_bounds: (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    let (x, y, w, h) = rect;
    let (vx, vy, vw, vh) = virtual_bounds;
    if vw <= 0 || vh <= 0 {
        return (
            x,
            y,
            w.max(MIN_RESTORE_WINDOW_WIDTH),
            h.max(MIN_RESTORE_WINDOW_HEIGHT),
        );
    }
    let min_w = MIN_RESTORE_WINDOW_WIDTH.min(vw);
    let min_h = MIN_RESTORE_WINDOW_HEIGHT.min(vh);
    let clamped_w = w.clamp(min_w, vw);
    let clamped_h = h.clamp(min_h, vh);
    let max_x = vx.saturating_add(vw.saturating_sub(clamped_w));
    let max_y = vy.saturating_add(vh.saturating_sub(clamped_h));
    let clamped_x = x.clamp(vx, max_x);
    let clamped_y = y.clamp(vy, max_y);
    (clamped_x, clamped_y, clamped_w, clamped_h)
}

/// Restores window position and size `(x, y, width, height)` clamped to the current Windows
/// virtual desktop (`SM_XVIRTUALSCREEN..SM_CYVIRTUALSCREEN`).
pub fn restore_window_rect(hwnd: HWND, rect: (i32, i32, i32, i32)) {
    if !is_valid_hwnd(hwnd) {
        return;
    }
    let virtual_bounds = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let (x, y, w, h) = clamp_window_rect_to_bounds(rect, virtual_bounds);
    unsafe {
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Switches the native Windows 10/11 titlebar to dark mode via `DwmSetWindowAttribute`
/// (tries Windows 11/22H2 attribute `20`, falling back to Windows 10 20H1 attribute `19`)
/// and forces a non-client frame repaint via `SetWindowPos(..., SWP_FRAMECHANGED)`.
pub fn apply_dark_titlebar(hwnd: HWND) {
    if !is_valid_hwnd(hwnd) {
        return;
    }
    let dark: i32 = 1;
    let size = size_of::<i32>() as u32;
    unsafe {
        if DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(20),
            &dark as *const i32 as *const c_void,
            size,
        )
        .is_err()
        {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(19),
                &dark as *const i32 as *const c_void,
                size,
            );
        }
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// Loads the embedded executable icon resource (ID 1 via `winresource`), falling back to
/// `IDI_APPLICATION` when running inside headless test harnesses without embedded resources.
#[allow(clippy::manual_dangling_ptr)]
fn load_app_icon_handle() -> HICON {
    // Win32 MAKEINTRESOURCEW(1): integer resource ID 1 encoded in the low 16 bits of a PCWSTR.
    let icon_resource_id = PCWSTR(std::ptr::without_provenance(1));
    unsafe {
        if let Ok(hmod) = GetModuleHandleW(None)
            && let Ok(handle) = LoadImageW(
                Some(hmod.into()),
                icon_resource_id,
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE | LR_SHARED,
            )
            && !handle.is_invalid()
        {
            return HICON(handle.0);
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

/// Best-effort working-set trim when hiding to tray so background memory stays minimal.
pub fn trim_working_set() {
    unsafe {
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Encodes a double-NUL-terminated Win32 file dialog filter string (`"Label\0*.ext\0All Files\0*.*\0\0"`).
pub fn build_file_filter_wide(label: &str, pattern: &str) -> Vec<u16> {
    let mut out = Vec::new();
    out.extend(label.encode_utf16());
    out.push(0);
    out.extend(pattern.encode_utf16());
    out.push(0);
    out.extend("All Files (*.*)".encode_utf16());
    out.push(0);
    out.extend("*.*".encode_utf16());
    out.push(0);
    out.push(0);
    out
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Opens a native Win32 Open File dialog (`GetOpenFileNameW` from `comdlg32`).
pub fn pick_open_file(
    owner: Option<HWND>,
    title: &str,
    filter_label: &str,
    filter_pattern: &str,
    default_ext: &str,
) -> Option<PathBuf> {
    let filter = build_file_filter_wide(filter_label, filter_pattern);
    let title_w = to_wide_null(title);
    let ext_w = to_wide_null(default_ext);
    let mut file_buf = vec![0u16; 1024];

    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner.unwrap_or_default(),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title_w.as_ptr()),
        lpstrDefExt: PCWSTR(ext_w.as_ptr()),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn).as_bool() };
    if !ok {
        return None;
    }

    let len = file_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(file_buf.len());
    if len == 0 {
        None
    } else {
        Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])))
    }
}

/// Opens a native Win32 Save File dialog (`GetSaveFileNameW` from `comdlg32`).
pub fn pick_save_file(
    owner: Option<HWND>,
    title: &str,
    default_name: &str,
    filter_label: &str,
    filter_pattern: &str,
    default_ext: &str,
) -> Option<PathBuf> {
    let filter = build_file_filter_wide(filter_label, filter_pattern);
    let title_w = to_wide_null(title);
    let ext_w = to_wide_null(default_ext);
    let mut file_buf = vec![0u16; 1024];
    let init_w: Vec<u16> = default_name.encode_utf16().collect();
    let copy_len = init_w.len().min(file_buf.len().saturating_sub(1));
    file_buf[..copy_len].copy_from_slice(&init_w[..copy_len]);

    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner.unwrap_or_default(),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title_w.as_ptr()),
        lpstrDefExt: PCWSTR(ext_w.as_ptr()),
        Flags: OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    let ok = unsafe { GetSaveFileNameW(&mut ofn).as_bool() };
    if !ok {
        return None;
    }

    let len = file_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(file_buf.len());
    if len == 0 {
        None
    } else {
        Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])))
    }
}

const ALLOWED_RELEASE_URL_PREFIX: &str = "https://github.com/seakyy/OmenMon-Reborn/";
const ALLOWED_PAWNIO_GITHUB_PREFIX: &str = "https://github.com/namazso/PawnIO.Setup/";

/// Strictly validates external browser URLs before passing them to `ShellExecuteW`:
/// - Requires `https://` scheme
/// - Rejects whitespace, control chars, `\`, `@`, and `.`/`..` (raw or percent-encoded) path traversal
/// - Allows ONLY official `seakyy/OmenMon-Reborn` GitHub URLs and official PawnIO download URLs.
pub fn validate_release_browser_url(url: &str) -> std::result::Result<(), String> {
    if url.is_empty() {
        return Err("URL is empty.".into());
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL must not contain whitespace or control characters.".into());
    }
    if url.contains('\\') || url.contains('@') {
        return Err("URL contains disallowed characters ('\\' or '@').".into());
    }
    let Some(without_scheme) = url.strip_prefix("https://") else {
        return Err("Only HTTPS URLs may be opened.".into());
    };

    // Strip query/fragment before checking path segments and percent-encoded traversal.
    let path_part = without_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let lower_path = path_part.to_ascii_lowercase();
    if lower_path.contains("%2e") || lower_path.contains("%2f") || lower_path.contains("%5c") {
        return Err("URL contains disallowed percent-encoded path characters.".into());
    }
    if let Some((_, rest)) = path_part.split_once('/') {
        for seg in rest.split('/') {
            if seg == "." || seg == ".." {
                return Err("URL must not contain relative path traversal segments.".into());
            }
        }
    }

    let pawnio_root = PAWNIO_DOWNLOAD_URL.trim_end_matches('/');
    let is_allowed = url == ALLOWED_RELEASE_URL_PREFIX.trim_end_matches('/')
        || url.starts_with(ALLOWED_RELEASE_URL_PREFIX)
        || url == pawnio_root
        || url == PAWNIO_DOWNLOAD_URL
        || url == ALLOWED_PAWNIO_GITHUB_PREFIX.trim_end_matches('/')
        || url.starts_with(ALLOWED_PAWNIO_GITHUB_PREFIX);

    if !is_allowed {
        return Err(
            "Only official OmenMon-Reborn GitHub and PawnIO HTTPS URLs may be opened.".into(),
        );
    }
    Ok(())
}

/// Queries the DPI-aware Windows small icon size (`SM_CXSMICON` / `SM_CYSMICON`) for crisp
/// system tray badge rasterization across 100%–250% DPI displays.
pub fn query_system_tray_icon_size() -> u32 {
    unsafe {
        let cx = GetSystemMetrics(SM_CXSMICON);
        let cy = GetSystemMetrics(SM_CYSMICON);
        let px = cx.max(cy);
        if px <= 0 {
            32
        } else {
            (px as u32).clamp(16, 64)
        }
    }
}

/// Returns `true` when Windows is configured with a Light taskbar theme
/// (`HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\SystemUsesLightTheme == 1`).
pub fn is_windows_taskbar_light_theme() -> bool {
    let mut val: u32 = 0;
    let mut size: u32 = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    status.is_ok() && val == 1
}

/// Attaches to the parent console ONLY when stdout is not already redirected (e.g. interactive
/// `cmd.exe` / PowerShell), preserving piped/captured stdout for `omenmon-gui --version`.
pub fn attach_parent_console_if_needed() {
    unsafe {
        let needs_console = match GetStdHandle(STD_OUTPUT_HANDLE) {
            Ok(h) if !h.is_invalid() && h != INVALID_HANDLE_VALUE && !h.0.is_null() => {
                GetFileType(h) == FILE_TYPE_UNKNOWN
            }
            _ => true,
        };
        if needs_console {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Opens a strictly validated official HTTPS URL (`seakyy/OmenMon-Reborn` or `pawnio.eu` /
/// `namazso/PawnIO.Setup`) in the user's default browser via `ShellExecuteW`.
pub fn open_https_url_in_browser(url: &str) -> std::result::Result<(), String> {
    validate_release_browser_url(url)?;
    let url_wide = to_wide_null(url);
    let hinst = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(url_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = hinst.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed to open URL (code {})", code))
    }
}

/// Copies UTF-16 characters into a fixed-size NUL-terminated Win32 buffer safely.
pub fn copy_str_to_utf16_buf<const N: usize>(src: &str, dst: &mut [u16; N]) {
    dst.fill(0);
    if N == 0 {
        return;
    }
    for (slot, ch) in dst.iter_mut().take(N - 1).zip(src.encode_utf16()) {
        *slot = ch;
    }
}

/// Ephemeral native Windows balloon/toast notification sender via `Shell_NotifyIconW(NIF_INFO)`.
///
/// Only shows a transient helper icon while a background notification is active; callers
/// invoke `remove()` after the toast duration so no duplicate `IDI_APPLICATION` tray icon
/// lingers permanently in the Windows notification area.
pub struct TrayBalloonNotifier {
    hwnd: HWND,
    added: bool,
    generation: u64,
}

impl TrayBalloonNotifier {
    pub fn new() -> Option<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let class_name = w!("OmenMonBalloonHelperWindow");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(balloon_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("OmenMonBalloon"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinst.into()),
                None,
            )
            .ok()?;

            Some(Self {
                hwnd,
                added: false,
                generation: 0,
            })
        }
    }

    /// Fires a native Windows tray balloon/toast notification and returns a generation token
    /// for deferred cleanup via [`Self::remove_if_generation`].
    pub fn notify(&mut self, title: &str, body: &str, is_warning: bool, timeout_ms: u32) -> u64 {
        self.generation = self.generation.saturating_add(1);
        if timeout_ms == 0 || !is_valid_hwnd(self.hwnd) {
            return self.generation;
        }
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: BALLOON_ICON_UID,
                uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
                hIcon: load_app_icon_handle(),
                dwInfoFlags: if is_warning { NIIF_WARNING } else { NIIF_INFO },
                Anonymous: NOTIFYICONDATAW_0 {
                    uTimeout: timeout_ms.clamp(1000, 30_000),
                },
                ..Default::default()
            };
            copy_str_to_utf16_buf("OmenMon Reborn", &mut nid.szTip);
            copy_str_to_utf16_buf(title, &mut nid.szInfoTitle);
            copy_str_to_utf16_buf(body, &mut nid.szInfo);

            if !self.added {
                if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                    self.added = true;
                }
            } else {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
        }
        self.generation
    }

    /// Removes the transient balloon icon only if no newer notification has replaced it.
    pub fn remove_if_generation(&mut self, expected_gen: u64) {
        if self.generation == expected_gen {
            self.remove();
        }
    }

    pub fn remove(&mut self) {
        if self.added && is_valid_hwnd(self.hwnd) {
            let nid = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: BALLOON_ICON_UID,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.added = false;
        }
    }
}

impl Drop for TrayBalloonNotifier {
    fn drop(&mut self) {
        self.remove();
        if is_valid_hwnd(self.hwnd) {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn balloon_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use tracing_subscriber::fmt::MakeWriter;

    #[test]
    fn test_build_file_filter_wide_double_nul_terminated() {
        let wide = build_file_filter_wide("OmenMon Fan Profile (*.xml)", "*.xml");
        assert!(wide.len() >= 4);
        assert_eq!(wide[wide.len() - 1], 0);
        assert_eq!(wide[wide.len() - 2], 0);
        let parts: Vec<String> = wide[..wide.len() - 2]
            .split(|&c| c == 0)
            .map(String::from_utf16_lossy)
            .collect();
        assert_eq!(
            parts,
            vec![
                "OmenMon Fan Profile (*.xml)",
                "*.xml",
                "All Files (*.*)",
                "*.*"
            ]
        );
    }

    #[test]
    fn test_copy_str_to_utf16_buf_truncates_safely_with_nul() {
        let mut buf = [0xFFFFu16; 6];
        copy_str_to_utf16_buf("OmenMonReborn", &mut buf);
        assert_eq!(buf[5], 0);
        assert_eq!(String::from_utf16_lossy(&buf[..5]), "OmenM");
    }

    #[test]
    fn test_trim_working_set_and_dark_titlebar_null_safe() {
        trim_working_set();
        apply_dark_titlebar(HWND::default());
        assert!(!is_valid_hwnd(HWND::default()));
        assert!(!is_window_minimized(HWND::default()));
        assert_eq!(get_window_rect(HWND::default()), None);
        restore_window_rect(HWND::default(), (100, 100, 1100, 720));
    }

    #[test]
    fn test_clamp_window_rect_to_bounds_handles_offscreen_and_multimonitor() {
        // Primary 1920x1080: off-screen right/bottom gets clamped inside virtual bounds
        assert_eq!(
            clamp_window_rect_to_bounds((2500, 1200, 1100, 720), (0, 0, 1920, 1080)),
            (820, 360, 1100, 720)
        );
        // Secondary left monitor (-1920..0): negative coordinates preserved when visible
        assert_eq!(
            clamp_window_rect_to_bounds((-1600, 120, 1100, 720), (-1920, 0, 3840, 1080)),
            (-1600, 120, 1100, 720)
        );
        // Undersized geometry snaps up to minimum 880x600
        assert_eq!(
            clamp_window_rect_to_bounds((50, 50, 400, 300), (0, 0, 1920, 1080)),
            (50, 50, 880, 600)
        );
        // Oversized geometry clamps to virtual screen size
        assert_eq!(
            clamp_window_rect_to_bounds((-500, -500, 4000, 2000), (0, 0, 1366, 768)),
            (0, 0, 1366, 768)
        );
    }

    #[test]
    fn test_rotating_log_writer_rotates_cleanly() {
        let dir = TempDir::new().unwrap();
        let log_path = dir.path().join("omenmon-gui.log");
        let writer = RotatingLogWriter::with_max_bytes(log_path.clone(), 1024);

        let chunk = vec![b'A'; 600];
        writer.make_writer().write_all(&chunk).unwrap();
        writer.make_writer().write_all(&chunk).unwrap(); // triggers rotation to .log.1
        writer.make_writer().flush().unwrap();

        let backup = backup_log_path(&log_path);
        assert!(log_path.exists());
        assert!(backup.exists());
        assert_eq!(std::fs::metadata(&log_path).unwrap().len(), 600);
        assert_eq!(std::fs::metadata(&backup).unwrap().len(), 600);
    }

    #[test]
    fn test_open_https_url_in_browser_strict_allowlist_rejects_untrusted_and_malformed() {
        for ok in [
            "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0",
            "https://github.com/seakyy/OmenMon-Reborn",
            PAWNIO_DOWNLOAD_URL,
            "https://pawnio.eu",
            "https://github.com/namazso/PawnIO.Setup/releases/latest",
        ] {
            assert!(
                validate_release_browser_url(ok).is_ok(),
                "Expected allowlisted URL '{}' to pass",
                ok
            );
        }
        for bad in [
            "",
            "http://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0",
            "http://pawnio.eu/",
            "https://evil.example.com/seakyy/OmenMon-Reborn/releases",
            "https://github.com/other/OmenMon-Reborn/releases",
            "https://github.com/seakyy/OmenMon-Reborn/../../attacker/repo",
            "https://github.com/seakyy/OmenMon-Reborn/releases/%2e%2e/%2e%2e/evil",
            "https://github.com/seakyy/OmenMon-Reborn/./releases",
            "https://github.com/seakyy/OmenMon-Reborn@evil.com/releases",
            "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0 --flag",
            "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0\ncalc.exe",
            "https://github.com/seakyy/OmenMon-Reborn/releases\\..\\evil",
            "https://pawnio.eu.evil.com/",
            "cmd.exe",
        ] {
            assert!(
                open_https_url_in_browser(bad).is_err(),
                "Expected URL '{}' to be strictly rejected",
                bad
            );
        }
    }

    #[test]
    fn test_query_system_tray_icon_size_and_taskbar_theme_safe() {
        let size = query_system_tray_icon_size();
        assert!((16..=64).contains(&size));
        let _light = is_windows_taskbar_light_theme();
    }
}
