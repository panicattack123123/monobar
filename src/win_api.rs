use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, POINT, WAIT_OBJECT_0,
};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, CreateEventW, CreateMutexW, GetCurrentThreadId, OpenEventW, OpenProcess,
    QueryFullProcessImageNameW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
    IsWindow, IsWindowVisible, SetForegroundWindow, SetWindowPos, ShowWindow, HWND_NOTOPMOST,
    HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW,
};

#[derive(Debug, Clone)]
pub struct ForegroundInfo {
    pub exe_name: String,
}

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

const MUTEX_NAME: &str = "Local\\MonobarSingleInstanceMutex";
const SHOW_EVENT_NAME: &str = "Local\\MonobarShowWindowEvent";

pub struct SingleInstanceGuard {
    mutex: HANDLE,
    show_event: HANDLE,
}

unsafe impl Send for SingleInstanceGuard {}
unsafe impl Sync for SingleInstanceGuard {}

impl SingleInstanceGuard {
    pub fn acquire() -> Option<Self> {
        unsafe {
            let mutex_w = to_wide(MUTEX_NAME);
            let mutex = CreateMutexW(std::ptr::null(), 1, mutex_w.as_ptr());
            if mutex.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(mutex);
                let ev_w = to_wide(SHOW_EVENT_NAME);
                let ev = OpenEventW(EVENT_MODIFY_STATE, 0, ev_w.as_ptr());
                if !ev.is_null() {
                    SetEvent(ev);
                    CloseHandle(ev);
                }
                return None;
            }

            let ev_w = to_wide(SHOW_EVENT_NAME);
            let show_event = CreateEventW(std::ptr::null(), 0, 0, ev_w.as_ptr());
            Some(Self { mutex, show_event })
        }
    }

    pub fn wait_show_requested(&self, timeout_ms: u32) -> bool {
        if self.show_event.is_null() {
            std::thread::sleep(std::time::Duration::from_millis(timeout_ms as u64));
            return false;
        }
        unsafe { WaitForSingleObject(self.show_event, timeout_ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.show_event.is_null() {
                CloseHandle(self.show_event);
            }
            if !self.mutex.is_null() {
                CloseHandle(self.mutex);
            }
        }
    }
}

pub fn get_foreground_hwnd() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

pub fn is_window_visible(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe { IsWindowVisible(hwnd as HWND) != 0 }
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

/// Shows and centers the window horizontally on the monitor under the cursor (~16% from top)
/// and brings it reliably to foreground.
pub fn show_hwnd_on_cursor_monitor(hwnd: isize, topmost: bool) {
    if hwnd == 0 {
        return;
    }
    let h = hwnd as HWND;
    unsafe {
        let mut rect = std::mem::zeroed();
        let (win_w, win_h) = if GetWindowRect(h, &mut rect) != 0 {
            (
                (rect.right - rect.left).max(400),
                (rect.bottom - rect.top).max(300),
            )
        } else {
            (840, 560)
        };

        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: std::mem::zeroed(),
            rcWork: std::mem::zeroed(),
            dwFlags: 0,
        };

        if !monitor.is_null() && GetMonitorInfoW(monitor, &mut mi) != 0 {
            let work = mi.rcWork;
            let work_w = (work.right - work.left).max(1);
            let work_h = (work.bottom - work.top).max(1);
            let x = work.left + ((work_w - win_w) / 2).max(0);
            let y_ideal = work.top + (work_h as f32 * 0.14) as i32;
            let y_max = (work.bottom - win_h - 16).max(work.top);
            let y = y_ideal.clamp(work.top + 12, y_max);

            SetWindowPos(
                h,
                std::ptr::null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }

        ShowWindow(h, SW_SHOW);
        ShowWindow(h, SW_RESTORE);
        SetWindowPos(
            h,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        if !topmost {
            SetWindowPos(
                h,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }

        // Attach thread input to the current foreground thread so SetForegroundWindow
        // works reliably even when triggered from the background hotkey/tray thread.
        let fg_hwnd = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg_hwnd.is_null() {
            GetWindowThreadProcessId(fg_hwnd, std::ptr::null_mut())
        } else {
            0
        };
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, 0);
        }
        let _ = InvalidateRect(h, std::ptr::null(), 0);
    }
}

pub fn hide_hwnd(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        ShowWindow(hwnd as HWND, SW_HIDE);
    }
}

pub fn set_hwnd_topmost(hwnd: isize, topmost: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let z = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        SetWindowPos(hwnd as HWND, z, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
    }
}

pub fn apply_dwm_style(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let h = hwnd as HWND;
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            h,
            20,
            &dark as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let corner: i32 = 2;
        let _ = DwmSetWindowAttribute(
            h,
            33,
            &corner as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let border_color: u32 = 0x002A2727;
        let _ = DwmSetWindowAttribute(
            h,
            34,
            &border_color as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn key_input(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Hides monobar, restores focus to `target_hwnd`, and simulates Ctrl+V.
pub fn send_paste_to_window(self_hwnd: isize, target_hwnd: isize) {
    hide_hwnd(self_hwnd);
    unsafe {
        if target_hwnd != 0 && IsWindow(target_hwnd as HWND) != 0 {
            SetForegroundWindow(target_hwnd as HWND);
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(55));

    unsafe {
        let mut inputs = Vec::with_capacity(8);
        // Ensure modifier keys from hotkey/Shift+Enter aren't held down when sending Ctrl+V
        if (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 {
            inputs.push(key_input(VK_MENU, true));
        }
        if (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 {
            inputs.push(key_input(VK_SHIFT, true));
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

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP_VAL: &str = "Monobar";

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let key_w = to_wide(RUN_KEY);
        let val_w = to_wide(APP_VAL);
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut size: u32 = 0;
        let res = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        );
        RegCloseKey(hkey);
        res == 0 && size > 0
    }
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    unsafe {
        let key_w = to_wide(RUN_KEY);
        let val_w = to_wide(APP_VAL);
        let mut hkey = std::ptr::null_mut();
        let open_res = RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_WRITE, &mut hkey);
        if open_res != 0 {
            return Err(format!("RegOpenKeyExW failed: {}", open_res));
        }

        let res = if enable {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let cmd = format!("\"{}\" --minimized", exe.display());
            let cmd_w = to_wide(&cmd);
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_SZ,
                cmd_w.as_ptr() as *const u8,
                (cmd_w.len() * 2) as u32,
            )
        } else {
            RegDeleteValueW(hkey, val_w.as_ptr())
        };

        RegCloseKey(hkey);
        if res == 0 || (!enable && res == 2) {
            Ok(())
        } else {
            Err(format!("Registry operation failed: {}", res))
        }
    }
}
