use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_BITFIELDS, BI_RGB};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    RemoveClipboardFormatListener, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT,
};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW,
    PostQuitMessage, RegisterClassW, TranslateMessage, HWND_MESSAGE, MSG, WM_APP,
    WM_CLIPBOARDUPDATE, WM_HOTKEY, WNDCLASSW,
};

use crate::i18n::Lang;
use crate::model::{classify_text, BarData, ClipContent, HotkeyPreset};
use crate::win_api::{
    get_foreground_hwnd, get_foreground_info, hide_hwnd, is_external_paste_target,
    is_window_visible, replace_file_atomic, to_wide, wake_hidden_hwnd,
};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

const HOTKEY_ID: i32 = 1;
const WM_APP_RELOAD_HOTKEY: u32 = WM_APP + 1;
const WM_APP_SHUTDOWN: u32 = WM_APP + 2;

#[derive(Debug, Clone)]
pub enum UiEvent {
    TogglePopup,
    ShowPopup,
    NewClipAdded,
    TimerFinished(String),
}

pub struct SharedState {
    pub data: Mutex<BarData>,
    pub dirty: AtomicBool,
    pub stop: AtomicBool,
    pub visible: AtomicBool,
    pub pinned: AtomicBool,
    pub main_hwnd: AtomicIsize,
    pub last_external_hwnd: AtomicIsize,
    pub daemon_hwnd: AtomicIsize,
    pub suppress_until: Mutex<Instant>,
    pub hotkey_status: Mutex<Result<HotkeyPreset, String>>,
    pub ui_events: Mutex<Vec<UiEvent>>,
}

impl SharedState {
    pub fn new(data: BarData, start_visible: bool) -> Arc<Self> {
        let preset = data.settings.hotkey;
        Arc::new(Self {
            data: Mutex::new(data),
            dirty: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            visible: AtomicBool::new(start_visible),
            pinned: AtomicBool::new(false),
            main_hwnd: AtomicIsize::new(0),
            last_external_hwnd: AtomicIsize::new(0),
            daemon_hwnd: AtomicIsize::new(0),
            suppress_until: Mutex::new(Instant::now()),
            hotkey_status: Mutex::new(Ok(preset)),
            ui_events: Mutex::new(Vec::new()),
        })
    }

    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
    }

    #[allow(dead_code)]
    pub fn save_now(&self) {
        if let Ok(d) = self.data.lock() {
            let _ = d.save();
            self.dirty.store(false, Ordering::Relaxed);
        }
    }

    pub fn save_if_dirty(&self) {
        if self.dirty.swap(false, Ordering::Relaxed) {
            if let Ok(d) = self.data.lock() {
                if d.save().is_err() && !d.loaded_unreadable {
                    self.dirty.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    pub fn push_event(&self, ev: UiEvent) {
        if let Ok(mut q) = self.ui_events.lock() {
            q.push(ev);
        }
    }

    pub fn drain_events(&self) -> Vec<UiEvent> {
        if let Ok(mut q) = self.ui_events.lock() {
            std::mem::take(&mut *q)
        } else {
            Vec::new()
        }
    }

    pub fn reload_hotkey(&self) {
        let hwnd = self.daemon_hwnd.load(Ordering::Relaxed);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as HWND, WM_APP_RELOAD_HOTKEY, 0, 0);
            }
        }
    }

    pub fn shutdown_daemon(&self) {
        let hwnd = self.daemon_hwnd.load(Ordering::Relaxed);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as HWND, WM_APP_SHUTDOWN, 0, 0);
            }
        }
    }

    pub fn suppress_clipboard_for(&self, dur: Duration) {
        if let Ok(mut t) = self.suppress_until.lock() {
            *t = Instant::now() + dur;
        }
    }

    fn is_suppressed(&self) -> bool {
        self.suppress_until
            .lock()
            .map(|t| Instant::now() < *t)
            .unwrap_or(false)
    }
}

struct DaemonCtx {
    shared: Arc<SharedState>,
    egui_ctx: egui::Context,
    fmt_exclude_monitor: u32,
    fmt_can_history: u32,
}

static DAEMON_CTX: OnceLock<DaemonCtx> = OnceLock::new();

pub fn spawn_daemon(shared: Arc<SharedState>, egui_ctx: egui::Context) {
    let _ = DAEMON_CTX.get_or_init(|| {
        let fmt_exclude_monitor = unsafe {
            let w = to_wide("ExcludeClipboardContentFromMonitorProcessing");
            RegisterClipboardFormatW(w.as_ptr())
        };
        let fmt_can_history = unsafe {
            let w = to_wide("CanIncludeInClipboardHistory");
            RegisterClipboardFormatW(w.as_ptr())
        };
        DaemonCtx {
            shared: shared.clone(),
            egui_ctx,
            fmt_exclude_monitor,
            fmt_can_history,
        }
    });

    std::thread::spawn(move || unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let class_name = to_wide("MonobarDaemonMsgWindow");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(daemon_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let title = to_wide("monobar_daemon");
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }

        shared.daemon_hwnd.store(hwnd as isize, Ordering::Relaxed);
        let _ = AddClipboardFormatListener(hwnd);
        register_current_hotkey(hwnd, &shared);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if shared.stop.load(Ordering::Relaxed) {
                break;
            }
        }

        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        shared.daemon_hwnd.store(0, Ordering::Relaxed);
    });
}

unsafe fn register_current_hotkey(hwnd: HWND, shared: &SharedState) {
    let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
    let (preset, lang) = shared
        .data
        .lock()
        .map(|d| (d.settings.hotkey, d.settings.lang))
        .unwrap_or((HotkeyPreset::AltSpace, Lang::default()));
    let (mods, vk) = preset.win32_mods_vk();
    let ok = RegisterHotKey(hwnd, HOTKEY_ID, mods | MOD_NOREPEAT, vk) != 0;
    if let Ok(mut st) = shared.hotkey_status.lock() {
        if ok {
            *st = Ok(preset);
        } else {
            let msg = if lang == Lang::Ru {
                format!(
                    "Хоткей {} занят другой программой — выбери другой в Настройках",
                    preset.label()
                )
            } else {
                format!(
                    "Hotkey {} is used by another app — pick another in Settings",
                    preset.label()
                )
            };
            *st = Err(msg);
        }
    }
}

unsafe extern "system" fn daemon_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(dctx) = DAEMON_CTX.get() {
        match msg {
            WM_HOTKEY if wparam as i32 == HOTKEY_ID => {
                let main_hwnd = dctx.shared.main_hwnd.load(Ordering::Relaxed);
                let fg = get_foreground_hwnd();
                let open_and_focused = is_window_visible(main_hwnd) && fg == main_hwnd;

                if open_and_focused {
                    dctx.shared.visible.store(false, Ordering::Relaxed);
                    hide_hwnd(main_hwnd);
                } else {
                    if is_external_paste_target(fg, main_hwnd) {
                        dctx.shared.last_external_hwnd.store(fg, Ordering::Relaxed);
                    }
                    dctx.shared.push_event(UiEvent::TogglePopup);
                    dctx.shared.visible.store(true, Ordering::Relaxed);
                    wake_hidden_hwnd(main_hwnd);
                    dctx.egui_ctx.request_repaint();
                }
                return 0;
            }
            WM_CLIPBOARDUPDATE => {
                handle_clipboard_update(dctx);
                return 0;
            }
            WM_APP_RELOAD_HOTKEY => {
                register_current_hotkey(hwnd, &dctx.shared);
                if dctx.shared.visible.load(Ordering::Relaxed) {
                    dctx.egui_ctx.request_repaint();
                }
                return 0;
            }
            WM_APP_SHUTDOWN => {
                let _ = RemoveClipboardFormatListener(hwnd);
                let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
                PostQuitMessage(0);
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn try_open_clipboard() -> bool {
    for _ in 0..6 {
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) != 0 {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    false
}

fn handle_clipboard_update(dctx: &DaemonCtx) {
    if dctx.shared.is_suppressed() {
        return;
    }

    let fg_info = get_foreground_info();
    let source_app = fg_info
        .as_ref()
        .map(|f| f.exe_name.clone())
        .unwrap_or_default();

    let (capture_images, is_ignored_app) = dctx
        .shared
        .data
        .lock()
        .map(|d| {
            let ign = !source_app.is_empty() && d.settings.ignored_apps.contains(&source_app);
            (d.settings.capture_images, ign)
        })
        .unwrap_or((true, false));

    if is_ignored_app {
        return;
    }

    if !try_open_clipboard() {
        return;
    }

    let captured = unsafe {
        let excluded = (dctx.fmt_exclude_monitor != 0
            && IsClipboardFormatAvailable(dctx.fmt_exclude_monitor) != 0)
            || is_history_disallowed(dctx.fmt_can_history);

        let res = if excluded {
            None
        } else if IsClipboardFormatAvailable(CF_HDROP) != 0 {
            read_hdrop_from_open_clipboard()
                .map(|paths| ClipContent::Files { paths })
        } else if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 {
            read_text_from_open_clipboard().and_then(|text| {
                if text.trim().is_empty() {
                    None
                } else {
                    let kind = classify_text(&text);
                    Some(ClipContent::Text { text, kind })
                }
            })
        } else if capture_images && IsClipboardFormatAvailable(CF_DIB) != 0 {
            read_dib_from_open_clipboard()
        } else {
            None
        };

        CloseClipboard();
        res
    };

    let Some(content) = captured else {
        return;
    };

    if let Ok(mut data) = dctx.shared.data.lock() {
        // If it's a new image, materialize PNG file using allocated ID
        let final_content = match content {
            ClipContent::Image {
                filename: temp_raw_marker,
                width,
                height,
                size_bytes: _,
                hash,
            } => {
                // Check if hash already exists so we don't write an extra PNG
                let existing = data.clips.iter().any(|c| {
                    matches!(&c.content, ClipContent::Image { hash: h, .. } if *h == hash)
                });
                if existing {
                    let _ = fs::remove_file(&temp_raw_marker);
                    ClipContent::Image {
                        filename: String::new(),
                        width,
                        height,
                        size_bytes: 0,
                        hash,
                    }
                } else {
                    let next_id = data.next_id.max(1);
                    let fname = format!("clip_{}.png", next_id);
                    let img_dir = BarData::images_dir();
                    let _ = fs::create_dir_all(&img_dir);
                    let dest = img_dir.join(&fname);
                    if replace_file_atomic(Path::new(&temp_raw_marker), &dest).is_err() {
                        let _ = fs::remove_file(&temp_raw_marker);
                        return;
                    }
                    let size_bytes = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
                    ClipContent::Image {
                        filename: fname,
                        width,
                        height,
                        size_bytes,
                        hash,
                    }
                }
            }
            other => other,
        };

        data.add_clip(final_content, source_app);
        dctx.shared.mark_dirty();
        dctx.shared.push_event(UiEvent::NewClipAdded);
        if dctx.shared.visible.load(Ordering::Relaxed) {
            dctx.egui_ctx.request_repaint();
        }
    }
}

unsafe fn is_history_disallowed(fmt_can_history: u32) -> bool {
    if fmt_can_history == 0 || IsClipboardFormatAvailable(fmt_can_history) == 0 {
        return false;
    }
    let handle = GetClipboardData(fmt_can_history);
    if handle.is_null() {
        return false;
    }
    let ptr = GlobalLock(handle);
    if ptr.is_null() {
        return false;
    }
    let size = GlobalSize(handle);
    let disallowed = if size >= 4 {
        let val = *(ptr as *const u32);
        val == 0
    } else {
        false
    };
    GlobalUnlock(handle);
    disallowed
}

unsafe fn read_text_from_open_clipboard() -> Option<String> {
    let handle = GetClipboardData(CF_UNICODETEXT);
    if handle.is_null() {
        return None;
    }
    let ptr = GlobalLock(handle) as *const u16;
    if ptr.is_null() {
        return None;
    }
    let max_u16 = GlobalSize(handle) / 2;
    let slice = std::slice::from_raw_parts(ptr, max_u16);
    let len = slice.iter().position(|&c| c == 0).unwrap_or(max_u16);
    let text = String::from_utf16_lossy(&slice[..len]);
    GlobalUnlock(handle);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

unsafe fn read_hdrop_from_open_clipboard() -> Option<Vec<String>> {
    let handle = GetClipboardData(CF_HDROP);
    if handle.is_null() {
        return None;
    }
    let hdrop = handle as HDROP;
    let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
    if count == 0 {
        return None;
    }
    let mut paths = Vec::with_capacity(count as usize);
    let mut buf = vec![0u16; 1024];
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
        if len > 0 {
            paths.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
    }
    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

unsafe fn read_dib_from_open_clipboard() -> Option<ClipContent> {
    let handle = GetClipboardData(CF_DIB);
    if handle.is_null() {
        return None;
    }
    let size = GlobalSize(handle);
    if size < std::mem::size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let ptr = GlobalLock(handle) as *const u8;
    if ptr.is_null() {
        return None;
    }
    let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
    GlobalUnlock(handle);

    let (w, h, rgba) = decode_dib_to_rgba(&bytes)?;
    let hash = fnv1a_64(&rgba);

    // Encode to a temp PNG in images_dir (renamed or dropped by caller)
    let img_dir = BarData::images_dir();
    let _ = fs::create_dir_all(&img_dir);
    let tmp_path = img_dir.join(format!("_tmp_{}.png", hash));
    encode_rgba_to_png(&tmp_path, w, h, &rgba).ok()?;

    Some(ClipContent::Image {
        filename: tmp_path.to_string_lossy().into_owned(),
        width: w,
        height: h,
        size_bytes: 0,
        hash,
    })
}

fn extract_masked_channel(px: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let shifted_mask = mask >> shift;
    if shifted_mask == 0 {
        return 0;
    }
    let val = (px & mask) >> shift;
    if shifted_mask == 0xFF {
        val as u8
    } else {
        ((val as u64 * 255 + (shifted_mask as u64 / 2)) / shifted_mask as u64) as u8
    }
}

fn decode_dib_to_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.len() < std::mem::size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    let hdr: BITMAPINFOHEADER = unsafe { std::ptr::read_unaligned(bytes.as_ptr() as *const _) };
    let header_size = hdr.biSize as usize;
    if header_size < 40 || header_size > bytes.len() {
        return None;
    }
    let w = hdr.biWidth;
    let h_signed = hdr.biHeight;
    let height = h_signed.unsigned_abs();
    if w <= 0 || height == 0 || w > 8192 || height > 8192 {
        return None;
    }
    let width = w as u32;
    if width > 4096 || height > 4096 {
        return None;
    }
    let top_down = h_signed < 0;
    let bpp = hdr.biBitCount;

    if bpp != 24 && bpp != 32 {
        return None;
    }
    if hdr.biCompression != BI_RGB && hdr.biCompression != BI_BITFIELDS {
        return None;
    }
    if hdr.biCompression == BI_BITFIELDS && bpp != 32 {
        return None;
    }

    // BI_BITFIELDS on 40-byte BITMAPINFOHEADER stores 3x u32 masks immediately after header;
    // BITMAPV2/V3/V4/V5 headers (>= 52 bytes) embed the channel masks starting at byte offset 40.
    let extra_masks = if hdr.biCompression == BI_BITFIELDS && header_size == 40 {
        12
    } else {
        0
    };
    let bitfield_masks: Option<(u32, u32, u32, u32)> = if hdr.biCompression == BI_BITFIELDS {
        if bytes.len() < 52 {
            return None;
        }
        let r_mask = u32::from_le_bytes(bytes[40..44].try_into().ok()?);
        let g_mask = u32::from_le_bytes(bytes[44..48].try_into().ok()?);
        let b_mask = u32::from_le_bytes(bytes[48..52].try_into().ok()?);
        if r_mask == 0 && g_mask == 0 && b_mask == 0 {
            return None;
        }
        let a_mask = if header_size >= 56 && bytes.len() >= 56 {
            u32::from_le_bytes(bytes[52..56].try_into().ok()?)
        } else {
            !(r_mask | g_mask | b_mask)
        };
        Some((r_mask, g_mask, b_mask, a_mask))
    } else {
        None
    };

    let palette_bytes = (hdr.biClrUsed as usize).checked_mul(4)?;
    let pixel_offset = header_size
        .checked_add(extra_masks)?
        .checked_add(palette_bytes)?;
    if pixel_offset >= bytes.len() {
        return None;
    }

    let stride = (((width as usize) * (bpp as usize) + 31) / 32) * 4;
    let needed = stride.checked_mul(height as usize)?;
    if bytes.len() < pixel_offset.checked_add(needed)? {
        return None;
    }

    let src = &bytes[pixel_offset..];
    let rgba_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let mut rgba = vec![255u8; rgba_len];
    let mut any_non_zero_alpha = false;
    let explicit_no_alpha = matches!(bitfield_masks, Some((_, _, _, 0)));

    for y in 0..height as usize {
        let src_y = if top_down { y } else { (height as usize) - 1 - y };
        let row = &src[src_y * stride..];
        for x in 0..width as usize {
            let dst_idx = (y * (width as usize) + x) * 4;
            if bpp == 32 {
                let s = x * 4;
                if let Some((r_mask, g_mask, b_mask, a_mask)) = bitfield_masks {
                    let px = u32::from_le_bytes([row[s], row[s + 1], row[s + 2], row[s + 3]]);
                    rgba[dst_idx] = extract_masked_channel(px, r_mask);
                    rgba[dst_idx + 1] = extract_masked_channel(px, g_mask);
                    rgba[dst_idx + 2] = extract_masked_channel(px, b_mask);
                    let a = if a_mask != 0 {
                        extract_masked_channel(px, a_mask)
                    } else {
                        255
                    };
                    if a != 0 {
                        any_non_zero_alpha = true;
                    }
                    rgba[dst_idx + 3] = a;
                } else {
                    rgba[dst_idx] = row[s + 2];
                    rgba[dst_idx + 1] = row[s + 1];
                    rgba[dst_idx + 2] = row[s];
                    let a = row[s + 3];
                    if a != 0 {
                        any_non_zero_alpha = true;
                    }
                    rgba[dst_idx + 3] = a;
                }
            } else {
                let s = x * 3;
                rgba[dst_idx] = row[s + 2];
                rgba[dst_idx + 1] = row[s + 1];
                rgba[dst_idx + 2] = row[s];
                rgba[dst_idx + 3] = 255;
                any_non_zero_alpha = true;
            }
        }
    }

    // Many Windows apps put 0 in the 4th byte of 32bpp DIBs (BGRX); treat all-zero alpha as opaque
    if bpp == 32 && !explicit_no_alpha && !any_non_zero_alpha {
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }

    Some((width, height, rgba))
}

fn encode_rgba_to_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = fs::File::create(path).map_err(|e| e.to_string())?;
    let w = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())
}

pub fn decode_png_to_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let file = fs::File::open(path).ok()?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];

    let rgba = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for rgb in bytes.chunks_exact(3) {
                out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for ga in bytes.chunks_exact(2) {
                out.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &g in bytes {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        _ => return None,
    };

    Some((info.width, info.height, rgba))
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn shared_lang(shared: &SharedState) -> Lang {
    shared
        .data
        .lock()
        .map(|d| d.settings.lang)
        .unwrap_or_default()
}

pub fn write_text_to_clipboard(shared: &SharedState, text: &str) -> Result<(), String> {
    let lang = shared_lang(shared);
    let wide = to_wide(text);
    let byte_len = wide.len() * 2;
    write_raw_to_clipboard(
        shared,
        CF_UNICODETEXT,
        unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, byte_len) },
        lang,
    )
}

pub fn write_image_png_to_clipboard(shared: &SharedState, png_path: &Path) -> Result<(), String> {
    let lang = shared_lang(shared);
    let (w, h, rgba) = decode_png_to_rgba(png_path)
        .ok_or_else(|| lang.pick("Не удалось прочитать PNG", "Failed to decode PNG").to_string())?;

    let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let row_bytes = (w as usize) * 4;
    let total_bytes = hdr_size + row_bytes * (h as usize);
    let mut dib = vec![0u8; total_bytes];

    let hdr = BITMAPINFOHEADER {
        biSize: hdr_size as u32,
        biWidth: w as i32,
        biHeight: h as i32, // bottom-up standard CF_DIB
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: (row_bytes * (h as usize)) as u32,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };

    unsafe {
        std::ptr::copy_nonoverlapping(&hdr as *const _ as *const u8, dib.as_mut_ptr(), hdr_size);
    }

    for y in 0..h as usize {
        let src_y = (h as usize) - 1 - y;
        for x in 0..w as usize {
            let s = (src_y * (w as usize) + x) * 4;
            let d = hdr_size + y * row_bytes + x * 4;
            dib[d] = rgba[s + 2]; // B
            dib[d + 1] = rgba[s + 1]; // G
            dib[d + 2] = rgba[s]; // R
            dib[d + 3] = rgba[s + 3]; // A
        }
    }

    write_raw_to_clipboard(shared, CF_DIB, &dib, lang)
}

pub fn write_files_to_clipboard(shared: &SharedState, paths: &[String]) -> Result<(), String> {
    let lang = shared_lang(shared);
    let dropfiles_size = std::mem::size_of::<DROPFILES>();
    let mut utf16_paths: Vec<u16> = Vec::new();
    for p in paths {
        utf16_paths.extend(p.encode_utf16());
        utf16_paths.push(0);
    }
    utf16_paths.push(0); // double null terminator

    let total_bytes = dropfiles_size + utf16_paths.len() * 2;
    let mut buf = vec![0u8; total_bytes];
    let df = DROPFILES {
        pFiles: dropfiles_size as u32,
        pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
        fNC: 0,
        fWide: 1,
    };

    unsafe {
        std::ptr::copy_nonoverlapping(&df as *const _ as *const u8, buf.as_mut_ptr(), dropfiles_size);
        std::ptr::copy_nonoverlapping(
            utf16_paths.as_ptr() as *const u8,
            buf.as_mut_ptr().add(dropfiles_size),
            utf16_paths.len() * 2,
        );
    }

    write_raw_to_clipboard(shared, CF_HDROP, &buf, lang)
}

fn write_raw_to_clipboard(
    shared: &SharedState,
    format: u32,
    data: &[u8],
    lang: Lang,
) -> Result<(), String> {
    if !try_open_clipboard() {
        return Err(lang
            .pick("Буфер обмена занят другим окном", "Clipboard is locked by another window")
            .to_string());
    }

    // Suppress clipboard listener right before writing (after PNG decode / buffer prep)
    shared.suppress_clipboard_for(Duration::from_millis(600));

    unsafe {
        let _ = EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, data.len());
        if hmem.is_null() {
            CloseClipboard();
            return Err("GlobalAlloc failed".to_string());
        }
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err("GlobalLock failed".to_string());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        GlobalUnlock(hmem);

        if SetClipboardData(format, hmem as HANDLE).is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err("SetClipboardData failed".to_string());
        }
        shared.suppress_clipboard_for(Duration::from_millis(600));
        CloseClipboard();
    }
    Ok(())
}
