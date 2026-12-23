use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use windows::core::{w, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
    OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW, NOTIFYICONDATAW_0,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumThreadWindows, GetParent, GetWindowLongW,
    IsWindow, LoadIconW, RegisterClassW, GWL_STYLE, HWND_MESSAGE, IDI_APPLICATION, WINDOW_EX_STYLE,
    WINDOW_STYLE, WNDCLASSW, WS_CAPTION,
};

const BALLOON_ICON_UID: u32 = 0x4F4D_0001;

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

/// Switches the native Windows 10/11 titlebar to dark mode via `DwmSetWindowAttribute`
/// (tries Windows 11/22H2 attribute `20`, falling back to Windows 10 20H1 attribute `19`).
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

    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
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

    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    if len == 0 {
        None
    } else {
        Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])))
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

/// Native Windows balloon/toast notification sender via `Shell_NotifyIconW(NIF_INFO)`.
///
/// Manages a dedicated hidden `HWND_MESSAGE` helper window so it never interferes with
/// `tray-icon`'s own `NOTIFYICONDATAW` icon ID.
pub struct TrayBalloonNotifier {
    hwnd: HWND,
    added: bool,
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

            Some(Self { hwnd, added: false })
        }
    }

    /// Fires a native Windows tray balloon/toast notification.
    pub fn notify(&mut self, title: &str, body: &str, is_warning: bool, timeout_ms: u32) {
        if timeout_ms == 0 || !is_valid_hwnd(self.hwnd) {
            return;
        }
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: BALLOON_ICON_UID,
                uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
                hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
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
    }
}
