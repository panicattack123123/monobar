use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenMutexW, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
    IsWindow, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOWNOACTIVATE,
};

pub use mono_core::win::{
    apply_dwm_style_for_theme, atomic_write, get_foreground_hwnd, get_system_dpi, hide_hwnd,
    hide_window_and_restore_focus, is_monitor_in_fullscreen, is_window_visible, monitor_for_hwnd,
    park_hwnd_offscreen, position_hwnd_on_cursor_monitor, query_fullscreen_state, set_hwnd_topmost,
    show_window_fullscreen_aware, to_wide, truncate_utf8, wake_hidden_hwnd, MonitorTarget,
    RevealOptions, WinEventFullscreenWatcher, WindowAnchor,
};

const MUTEX_NAME: &str = "Local\\MonobarSingleInstanceMutex";
const SHOW_EVENT_NAME: &str = "Local\\MonobarShowWindowEvent";
const APP_VAL: &str = "Monobar";

pub fn should_hide_tray() -> bool {
    if std::env::args().any(|a| a == "--no-tray") {
        return true;
    }
    unsafe {
        let name = to_wide("Local\\monohub_hide_child_trays");
        let h = OpenMutexW(0x0010_0000, 0, name.as_ptr());
        if !h.is_null() {
            let _ = CloseHandle(h);
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone)]
pub struct ForegroundInfo {
    pub exe_name: String,
}

pub struct SingleInstanceGuard(mono_core::win::SingleInstanceGuard);

impl SingleInstanceGuard {
    pub fn acquire() -> Option<Self> {
        mono_core::win::SingleInstanceGuard::acquire(MUTEX_NAME, SHOW_EVENT_NAME).map(Self)
    }

    pub fn wait_show_until_stopped(&self) -> bool {
        self.0.wait_show_until_stopped()
    }

    pub fn signal_waiter(&self) {
        self.0.signal_waiter();
    }
}

pub fn show_hwnd_noactivate_topmost(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        ShowWindow(hwnd_raw as HWND, SW_SHOWNOACTIVATE);
    }
    set_hwnd_topmost(hwnd_raw, true);
}

pub fn is_autostart_enabled() -> bool {
    mono_core::win::is_autostart_enabled(APP_VAL)
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    mono_core::win::set_autostart(APP_VAL, enable)
}

/// Returns true if `hwnd` is a real external application window suitable for auto-paste
/// (filters out our own window, Windows taskbar/tray, and desktop shell windows).
pub fn is_external_paste_target(hwnd: isize, self_hwnd: isize) -> bool {
    if hwnd == 0 || hwnd == self_hwnd {
        return false;
    }
    unsafe {
        let h = hwnd as HWND;
        if IsWindow(h) == 0 {
            return false;
        }
        let mut cls = [0u16; 128];
        let len = GetClassNameW(h, cls.as_mut_ptr(), cls.len() as i32);
        if len > 0 {
            let name = String::from_utf16_lossy(&cls[..len as usize]);
            if matches!(
                name.as_str(),
                "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "NotifyIconOverflowWindow"
                    | "TopLevelWindowForOverflowXamlIsland"
                    | "Progman"
                    | "WorkerW"
            ) {
                return false;
            }
        }
        true
    }
}

/// Atomically replaces `dst` with `src` using `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`
/// without deleting `dst` beforehand, falling back to `std::fs::rename` if needed.
pub fn replace_file_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst_w: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    let ok = unsafe {
        MoveFileExW(
            src_w.as_ptr(),
            dst_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        std::fs::rename(src, dst).map_err(|e| e.to_string())
    }
}

pub fn get_foreground_info() -> Option<ForegroundInfo> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return None;
        }

        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc_handle.is_null() {
            return None;
        }

        let mut path_buf = [0u16; 1024];
        let mut size = path_buf.len() as u32;
        let ok = QueryFullProcessImageNameW(proc_handle, 0, path_buf.as_mut_ptr(), &mut size);
        CloseHandle(proc_handle);

        if ok == 0 || size == 0 {
            return None;
        }

        let full_path = String::from_utf16_lossy(&path_buf[..size as usize]);
        let exe_name = Path::new(&full_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown.exe")
            .to_lowercase();

        Some(ForegroundInfo { exe_name })
    }
}

fn key_input(vk: u16, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Hides monobar, restores focus to `target_hwnd`, and simulates Ctrl+V.
pub fn send_paste_to_window(self_hwnd: isize, target_hwnd: isize) {
    set_hwnd_topmost(self_hwnd, false);
    hide_hwnd(self_hwnd);
    if target_hwnd == 0 {
        return;
    }
    unsafe {
        let target = target_hwnd as HWND;
        if IsWindow(target) == 0 {
            return;
        }
        if IsIconic(target) != 0 {
            ShowWindow(target, SW_RESTORE);
        }
        let fg_hwnd = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let target_tid = GetWindowThreadProcessId(target, std::ptr::null_mut());
        let fg_tid = if !fg_hwnd.is_null() {
            GetWindowThreadProcessId(fg_hwnd, std::ptr::null_mut())
        } else {
            0
        };
        let attach_fg = fg_tid != 0
            && fg_tid != cur_tid
            && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
        let attach_target = target_tid != 0
            && target_tid != cur_tid
            && target_tid != fg_tid
            && AttachThreadInput(cur_tid, target_tid, 1) != 0;
        let _ = BringWindowToTop(target);
        let _ = SetForegroundWindow(target);
        if attach_target {
            let _ = AttachThreadInput(cur_tid, target_tid, 0);
        }
        if attach_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, 0);
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(55));

    unsafe {
        let mut inputs = Vec::with_capacity(12);
        // Ensure modifier keys from hotkey/Shift+Enter aren't held down when sending Ctrl+V
        for vk in [VK_MENU, VK_SHIFT, VK_CONTROL, VK_LWIN, VK_RWIN] {
            if (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 {
                inputs.push(key_input(vk, true));
            }
        }
        const VK_V: u16 = 0x56;
        inputs.push(key_input(VK_CONTROL, false));
        inputs.push(key_input(VK_V, false));
        inputs.push(key_input(VK_V, true));
        inputs.push(key_input(VK_CONTROL, true));

        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}

pub fn play_chime_wav(wav: &[u8]) {
    if wav.is_empty() {
        return;
    }
    unsafe {
        let _ = PlaySoundW(
            wav.as_ptr() as *const u16,
            std::ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}
