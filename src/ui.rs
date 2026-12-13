use chrono::Local;
use eframe::egui::{
    self, Align, Color32, ColorImage, CursorIcon, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Id, Key, Layout, Margin, Rect, ResizeDirection, RichText, Rounding, Sense, Stroke,
    TextureHandle, TextureOptions, Vec2, ViewportCommand,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::calc::{self, CalcResult};
use crate::clipboard::{
    decode_png_to_rgba, spawn_daemon, write_files_to_clipboard, write_image_png_to_clipboard,
    write_text_to_clipboard, SharedState, UiEvent,
};
use crate::i18n::Lang;
use crate::model::{
    format_bytes, format_relative_time, rgba_to_hsl, BarData, ClipContent, ClipEntry, HotkeyPreset,
    NotePage, TextKind, TimerEntry, TodoItem,
};
use crate::timer::{
    build_chime_wav, format_countdown_ms, format_duration_short, format_stopwatch_ms,
    parse_timer_command_with_lang, ParsedTimer, StopwatchState,
};
use crate::tray::{AppTray, TrayAction};
use crate::updater::{open_url, UpdaterHandle};
use crate::win_api::{
    apply_dwm_style, get_foreground_hwnd, hide_hwnd, is_autostart_enabled,
    is_external_paste_target, is_window_visible, park_hwnd_offscreen, play_chime_wav,
    position_hwnd_on_cursor_monitor, send_paste_to_window, set_autostart, set_hwnd_topmost,
    show_hwnd_on_cursor_monitor, spawn_hidden_poll_guard, wake_hidden_hwnd, SingleInstanceGuard,
};

// Monochrome Glass Palette (matching monotrack)
const BG_CANVAS: Color32 = Color32::from_rgb(9, 9, 11); // #09090B
const BG_CARD: Color32 = Color32::from_rgb(17, 17, 20); // #111114
const BG_SURFACE: Color32 = Color32::from_rgb(24, 24, 27); // #18181B
const BG_HOVER: Color32 = Color32::from_rgb(34, 34, 39); // #222227
const BORDER_SUBTLE: Color32 = Color32::from_rgb(34, 34, 40);
const BORDER_STRONG: Color32 = Color32::from_rgb(60, 60, 70);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(250, 250, 250); // #FAFAFA
const TEXT_SECONDARY: Color32 = Color32::from_rgb(161, 161, 170); // #A1A1AA
const TEXT_MUTED: Color32 = Color32::from_rgb(113, 113, 122); // #71717A
const BAR_EMPTY: Color32 = Color32::from_rgb(28, 28, 33);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clipboard,
    Notes,
    Timers,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipFilter {
    All,
    Pinned,
    Text,
    Links,
    Images,
    Files,
}

impl ClipFilter {
    const ALL: [ClipFilter; 6] = [
        ClipFilter::All,
        ClipFilter::Pinned,
        ClipFilter::Text,
        ClipFilter::Links,
        ClipFilter::Images,
        ClipFilter::Files,
    ];

    fn label(&self, lang: Lang) -> &'static str {
        match self {
            ClipFilter::All => lang.pick("Все", "All"),
            ClipFilter::Pinned => lang.pick("Закреплённые", "Pinned"),
            ClipFilter::Text => lang.pick("Текст", "Text"),
            ClipFilter::Links => lang.pick("Ссылки", "Links"),
            ClipFilter::Images => lang.pick("Картинки", "Images"),
            ClipFilter::Files => lang.pick("Файлы", "Files"),
        }
    }
}

pub struct MonobarApp {
    state: Arc<SharedState>,
    _instance_guard: Arc<SingleInstanceGuard>,
    tray: Option<AppTray>,
    updater: UpdaterHandle,
    hwnd: isize,
    tab: Tab,
    dwm_applied: bool,
    shown_at: Instant,
    focus_search_pending: bool,
    startup_stage: u8,
    hide_after_first_frame: bool,
    was_visible: bool,
    pending_reveal: bool,
    repaint_burst: u8,

    // Clipboard tab state
    search_query: String,
    clip_filter: ClipFilter,
    selected_clip_id: Option<u64>,
    scroll_to_selected: bool,
    image_cache: HashMap<u64, (Instant, Option<TextureHandle>)>,

    // Notes tab state
    active_note_id: u64,
    editing_note_title: Option<u64>,
    note_title_buf: String,
    focus_note_title_pending: bool,
    new_todo_text: String,

    // Timers tab state
    timer_custom_input: String,
    stopwatch: StopwatchState,
    chime_wav: Arc<Vec<u8>>,

    // Settings tab state
    new_ignored_app: String,
    autostart_cached: bool,

    // Toast & lifecycle
    status_toast: Option<(String, Instant)>,
    last_tooltip_update: Instant,
    force_quit: bool,
}

impl MonobarApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        state: Arc<SharedState>,
        instance_guard: SingleInstanceGuard,
        start_minimized: bool,
    ) -> Self {
        configure_fonts_and_style(&cc.egui_ctx);

        let hwnd = cc
            .window_handle()
            .ok()
            .and_then(|h| match h.as_raw() {
                RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                _ => None,
            })
            .unwrap_or(0);

        state.main_hwnd.store(hwnd, Ordering::Relaxed);
        if start_minimized {
            park_hwnd_offscreen(hwnd);
        } else {
            position_hwnd_on_cursor_monitor(hwnd);
            apply_dwm_style(hwnd);
        }

        let init_lang = state
            .data
            .lock()
            .map(|d| d.settings.lang)
            .unwrap_or_default();
        let tray = AppTray::new(cc.egui_ctx.clone(), state.clone(), hwnd, init_lang).ok();
        let updater = {
            let st_en = state.clone();
            let st_stop = state.clone();
            let st_vis = state.clone();
            let ctx_u = cc.egui_ctx.clone();
            UpdaterHandle::spawn(
                "panicattack123123/monobar",
                env!("CARGO_PKG_VERSION"),
                move || {
                    st_en
                        .data
                        .lock()
                        .map(|d| d.settings.check_updates)
                        .unwrap_or(true)
                },
                move || st_stop.stop.load(Ordering::Relaxed),
                move || {
                    if st_vis.visible.load(Ordering::Relaxed) {
                        ctx_u.request_repaint();
                    }
                },
            )
        };
        let autostart_cached = is_autostart_enabled();
        let chime_wav = Arc::new(build_chime_wav());

        // Spawn Win32 clipboard + hotkey daemon
        spawn_daemon(state.clone(), cc.egui_ctx.clone());

        // Background thread for relaunch wakeups, active timer countdowns, and periodic saves
        let guard = Arc::new(instance_guard);
        {
            let g = guard.clone();
            let ctx = cc.egui_ctx.clone();
            let st = state.clone();
            let wav = chime_wav.clone();
            std::thread::spawn(move || {
                let mut last_tick = Instant::now();
                let mut last_save = Instant::now();
                while !st.stop.load(Ordering::Relaxed) {
                    if g.wait_show_requested(200) {
                        let fg = get_foreground_hwnd();
                        if is_external_paste_target(fg, hwnd) {
                            st.last_external_hwnd.store(fg, Ordering::Relaxed);
                        }
                        st.push_event(UiEvent::ShowPopup);
                        st.visible.store(true, Ordering::Relaxed);
                        wake_hidden_hwnd(hwnd);
                        ctx.request_repaint();
                    }

                    let elapsed_ms = last_tick.elapsed().as_millis() as u64;
                    last_tick = Instant::now();
                    if elapsed_ms > 0 {
                        let mut finished_labels = Vec::new();
                        let mut sound_enabled = true;
                        let mut any_running = false;
                        if let Ok(mut d) = st.data.lock() {
                            sound_enabled = d.settings.sound_on_timer;
                            for t in d.timers.iter_mut() {
                                if t.running && !t.finished {
                                    any_running = true;
                                    if t.remaining_ms <= elapsed_ms {
                                        t.remaining_ms = 0;
                                        t.running = false;
                                        t.finished = true;
                                        finished_labels.push(t.label.clone());
                                        st.mark_dirty();
                                    } else {
                                        t.remaining_ms -= elapsed_ms;
                                    }
                                }
                            }
                        }

                        if !finished_labels.is_empty() {
                            if sound_enabled {
                                play_chime_wav(&wav);
                            }
                            for lbl in finished_labels {
                                st.push_event(UiEvent::TimerFinished(lbl));
                            }
                            st.visible.store(true, Ordering::Relaxed);
                            wake_hidden_hwnd(hwnd);
                            ctx.request_repaint();
                        } else if any_running && st.visible.load(Ordering::Relaxed) {
                            ctx.request_repaint();
                        }
                    }

                    if last_save.elapsed() >= Duration::from_secs(2) {
                        last_save = Instant::now();
                        st.save_if_dirty();
                    }
                }
            });
        }

        let (active_note_id, first_clip_id) = state
            .data
            .lock()
            .map(|d| {
                let nid = d.notes.first().map(|n| n.id).unwrap_or(1);
                let cid = d.clips.first().map(|c| c.id);
                (nid, cid)
            })
            .unwrap_or((1, None));

        spawn_hidden_poll_guard(
            hwnd,
            {
                let st = state.clone();
                move || st.visible.load(Ordering::Relaxed)
            },
            {
                let st = state.clone();
                move || st.stop.load(Ordering::Relaxed)
            },
        );

        Self {
            state,
            _instance_guard: guard,
            tray,
            updater,
            hwnd,
            tab: Tab::Clipboard,
            dwm_applied: !start_minimized,
            shown_at: Instant::now(),
            focus_search_pending: !start_minimized,
            startup_stage: 0,
            hide_after_first_frame: start_minimized,
            was_visible: !start_minimized,
            pending_reveal: false,
            repaint_burst: 2,
            search_query: String::new(),
            clip_filter: ClipFilter::All,
            selected_clip_id: first_clip_id,
            scroll_to_selected: false,
            image_cache: HashMap::new(),
            active_note_id,
            editing_note_title: None,
            note_title_buf: String::new(),
            focus_note_title_pending: false,
            new_todo_text: String::new(),
            timer_custom_input: String::new(),
            stopwatch: StopwatchState::default(),
            chime_wav,
            new_ignored_app: String::new(),
            autostart_cached,
            status_toast: None,
            last_tooltip_update: Instant::now() - Duration::from_secs(20),
            force_quit: false,
        }
    }

    fn lang(&self) -> Lang {
        self.state
            .data
            .lock()
            .map(|d| d.settings.lang)
            .unwrap_or_default()
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn set_visible(&mut self, ctx: &egui::Context, show: bool) {
        self.state.visible.store(show, Ordering::Relaxed);
        if show {
            let fg = get_foreground_hwnd();
            if is_external_paste_target(fg, self.hwnd) {
                self.state.last_external_hwnd.store(fg, Ordering::Relaxed);
            }
            if self.tab == Tab::Clipboard {
                self.focus_search_pending = true;
            }
            if !self.was_visible || !is_window_visible(self.hwnd) {
                self.was_visible = true;
                self.pending_reveal = true;
                self.shown_at = Instant::now();
                self.dwm_applied = false;
                wake_hidden_hwnd(self.hwnd);
                ctx.request_repaint();
            } else {
                let pinned = self.state.pinned.load(Ordering::Relaxed);
                show_hwnd_on_cursor_monitor(self.hwnd, pinned);
                apply_dwm_style(self.hwnd);
                self.shown_at = Instant::now();
                self.dwm_applied = true;
                self.repaint_burst = 2;
                ctx.request_repaint();
            }
        } else {
            self.was_visible = false;
            self.pending_reveal = false;
            self.repaint_burst = 0;
            hide_hwnd(self.hwnd);
        }
    }

    fn handle_events_and_tray(&mut self, ctx: &egui::Context) {
        for ev in self.state.drain_events() {
            match ev {
                UiEvent::TogglePopup | UiEvent::ShowPopup => {
                    if self.state.visible.load(Ordering::Relaxed) {
                        self.shown_at = Instant::now();
                        if self.tab == Tab::Clipboard {
                            self.focus_search_pending = true;
                        }
                        if self.startup_stage >= 2
                            && self.was_visible
                            && !self.pending_reveal
                            && is_window_visible(self.hwnd)
                        {
                            let pinned = self.state.pinned.load(Ordering::Relaxed);
                            show_hwnd_on_cursor_monitor(self.hwnd, pinned);
                            apply_dwm_style(self.hwnd);
                            self.dwm_applied = true;
                            self.repaint_burst = 2;
                        } else {
                            self.dwm_applied = false;
                        }
                    }
                }
                UiEvent::NewClipAdded => {
                    if let Ok(d) = self.state.data.lock() {
                        if let Some(first) = d.clips.first() {
                            self.selected_clip_id = Some(first.id);
                        }
                        self.image_cache
                            .retain(|id, _| d.clips.iter().any(|c| c.id == *id));
                    }
                }
                UiEvent::TimerFinished(lbl) => {
                    let lang = self.lang();
                    self.tab = Tab::Timers;
                    self.shown_at = Instant::now();
                    if self.startup_stage >= 2
                        && self.was_visible
                        && !self.pending_reveal
                        && is_window_visible(self.hwnd)
                    {
                        let pinned = self.state.pinned.load(Ordering::Relaxed);
                        show_hwnd_on_cursor_monitor(self.hwnd, pinned);
                        apply_dwm_style(self.hwnd);
                        self.dwm_applied = true;
                        self.repaint_burst = 2;
                    } else {
                        self.dwm_applied = false;
                    }
                    self.show_toast(format!("{}: {}", lang.pick("Время вышло", "Time's up"), lbl));
                }
            }
        }

        let actions = if let Some(ref tray) = self.tray {
            tray.poll_actions()
        } else {
            Vec::new()
        };

        for action in actions {
            match action {
                TrayAction::OpenNotes => {
                    self.tab = Tab::Notes;
                    self.focus_search_pending = false;
                    self.shown_at = Instant::now();
                    if self.startup_stage >= 2
                        && self.was_visible
                        && !self.pending_reveal
                        && is_window_visible(self.hwnd)
                    {
                        let pinned = self.state.pinned.load(Ordering::Relaxed);
                        show_hwnd_on_cursor_monitor(self.hwnd, pinned);
                        apply_dwm_style(self.hwnd);
                        self.dwm_applied = true;
                        self.repaint_burst = 2;
                    } else {
                        self.dwm_applied = false;
                    }
                }
                TrayAction::OpenDataFolder => {
                    let dir = BarData::data_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new("explorer").arg(dir).spawn();
                }
                TrayAction::Quit => {
                    self.force_quit = true;
                    self.state.stop.store(true, Ordering::Relaxed);
                    self.state.shutdown_daemon();
                    self.state.save_if_dirty();
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }

        if self.last_tooltip_update.elapsed() >= Duration::from_secs(2) {
            self.last_tooltip_update = Instant::now();
            if let Some(ref tray) = self.tray {
                if let Ok(d) = self.state.data.lock() {
                    let running_timer = d.timers.iter().find(|t| t.running && !t.finished);
                    let tip = if let Some(t) = running_timer {
                        format!(
                            "monobar · {} · {}",
                            format_countdown_ms(t.remaining_ms),
                            t.label
                        )
                    } else {
                        format!(
                            "monobar · {} · {}: {}",
                            d.settings.hotkey.label(),
                            d.settings.lang.pick("Буфер", "Clips"),
                            d.clips.len()
                        )
                    };
                    tray.set_tooltip(&tip);
                }
            }
        }
    }

    fn execute_copy_or_paste(&mut self, entry: &ClipEntry, force_plain: bool, auto_paste: bool) {
        let res = match &entry.content {
            ClipContent::Text { text, .. } => write_text_to_clipboard(&self.state, text),
            ClipContent::Image { filename, .. } => {
                if force_plain {
                    write_text_to_clipboard(
                        &self.state,
                        &BarData::images_dir().join(filename).to_string_lossy(),
                    )
                } else {
                    write_image_png_to_clipboard(
                        &self.state,
                        &BarData::images_dir().join(filename),
                    )
                }
            }
            ClipContent::Files { paths } => {
                if force_plain {
                    write_text_to_clipboard(&self.state, &paths.join("\r\n"))
                } else {
                    write_files_to_clipboard(&self.state, paths)
                }
            }
        };

        match res {
            Ok(()) => {
                if auto_paste {
                    let target = self.state.last_external_hwnd.load(Ordering::Relaxed);
                    let self_hwnd = self.hwnd;
                    self.state.visible.store(false, Ordering::Relaxed);
                    self.was_visible = false;
                    self.pending_reveal = false;
                    self.repaint_burst = 0;
                    std::thread::spawn(move || {
                        send_paste_to_window(self_hwnd, target);
                    });
                } else {
                    let lang = self.lang();
                    self.show_toast(lang.pick("Скопировано в буфер", "Copied to clipboard"));
                }
            }
            Err(e) => {
                self.show_toast(e);
            }
        }
    }

    fn start_timer(&mut self, parsed: ParsedTimer) {
        if let Ok(mut d) = self.state.data.lock() {
            let id = d.alloc_id();
            d.timers.insert(
                0,
                TimerEntry {
                    id,
                    label: parsed.label.clone(),
                    total_secs: parsed.secs,
                    remaining_ms: parsed.secs.saturating_mul(1000),
                    running: true,
                    finished: false,
                },
            );
            self.state.mark_dirty();
        }
        self.tab = Tab::Timers;
        let lang = self.lang();
        self.show_toast(format!("{}: {}", lang.pick("Таймер запущен", "Timer started"), parsed.label));
    }

    fn start_preset_timer(&mut self, secs: u64, label: &str) {
        self.start_timer(ParsedTimer {
            secs,
            label: label.to_string(),
            display: format_countdown_ms(secs.saturating_mul(1000)),
        });
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        let is_pinned = self.state.pinned.load(Ordering::Relaxed);
        let (hotkey_lbl, running_timers, finished_timers, skipped_update_tag) = self
            .state
            .data
            .lock()
            .map(|d| {
                let r = d.timers.iter().filter(|t| t.running && !t.finished).count();
                let f = d.timers.iter().filter(|t| t.finished).count();
                (
                    d.settings.hotkey.label(),
                    r,
                    f,
                    d.settings.skipped_update_tag.clone(),
                )
            })
            .unwrap_or(("Alt+Space", 0, 0, String::new()));

        let show_hotkey_badge = ctx.screen_rect().width() >= 760.0;

        egui::TopBottomPanel::top("monobar_top")
            .frame(
                Frame::none()
                    .fill(BG_CANVAS)
                    .inner_margin(Margin::symmetric(16.0, 10.0))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Draggable title/brand region
                    let drag_resp = ui
                        .horizontal(|ui| {
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            ui.painter().rect_filled(
                                dot_rect.shrink(1.0),
                                Rounding::same(3.0),
                                TEXT_PRIMARY,
                            );
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new("monobar")
                                        .font(FontId::new(15.0, FontFamily::Monospace))
                                        .color(TEXT_PRIMARY)
                                        .strong(),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend),
                            );
                            if show_hotkey_badge {
                                ui.add_space(4.0);
                                Frame::none()
                                    .fill(BG_SURFACE)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .rounding(Rounding::same(5.0))
                                    .inner_margin(Margin::symmetric(6.0, 2.0))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(hotkey_lbl)
                                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                                    .color(TEXT_MUTED),
                                            )
                                            .wrap_mode(egui::TextWrapMode::Extend),
                                        );
                                    });
                            }
                        })
                        .response
                        .interact(Sense::drag());
                    if drag_resp.drag_started() {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }

                    ui.add_space(8.0);

                    let lang = self.lang();
                    // Navigation tabs
                    self.nav_pill(ui, Tab::Clipboard, lang.pick("Буфер", "Clipboard"));
                    self.nav_pill(ui, Tab::Notes, lang.pick("Заметки", "Notes"));
                    let timers_word = lang.pick("Таймеры", "Timers");
                    let timer_title = if finished_timers > 0 {
                        format!("{} ({}!)", timers_word, finished_timers)
                    } else if running_timers > 0 {
                        format!("{} ({})", timers_word, running_timers)
                    } else {
                        timers_word.to_string()
                    };
                    self.nav_pill(ui, Tab::Timers, &timer_title);
                    self.nav_pill(ui, Tab::Settings, lang.pick("Настройки", "Settings"));

                    // Fill remaining space as drag handle & align right controls
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let close_btn = ui.add(
                            egui::Button::new(
                                RichText::new("—")
                                    .font(FontId::new(13.0, FontFamily::Monospace))
                                    .color(TEXT_SECONDARY),
                            )
                            .fill(BG_SURFACE)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .rounding(Rounding::same(6.0))
                            .min_size(Vec2::new(28.0, 24.0)),
                        );
                        if close_btn
                            .on_hover_text(lang.pick("Свернуть в трей (Esc)", "Minimize to tray (Esc)"))
                            .clicked()
                        {
                            self.set_visible(ctx, false);
                        }

                        ui.add_space(4.0);

                        let pin_fill = if is_pinned { TEXT_PRIMARY } else { BG_SURFACE };
                        let pin_text_col = if is_pinned { BG_CANVAS } else { TEXT_SECONDARY };
                        let pin_lbl = if is_pinned { "PIN" } else { "pin" };
                        let pin_btn = ui.add(
                            egui::Button::new(
                                RichText::new(pin_lbl)
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .color(pin_text_col),
                            )
                            .fill(pin_fill)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .rounding(Rounding::same(6.0))
                            .min_size(Vec2::new(36.0, 24.0)),
                        );
                        if pin_btn
                            .on_hover_text(lang.pick(
                                "Закрепить окно поверх всех (не скрывать при потере фокуса)",
                                "Pin window on top (keep open on blur)",
                            ))
                            .clicked()
                        {
                            let next = !is_pinned;
                            self.state.pinned.store(next, Ordering::Relaxed);
                            set_hwnd_topmost(self.hwnd, next);
                        }

                        // Quiet Option B update badge (zero popups)
                        let upd = self.updater.snapshot();
                        if let Some(info) = upd.info {
                            if info.is_newer && info.latest_tag != skipped_update_tag {
                                ui.add_space(4.0);
                                let upd_btn = egui::Button::new(
                                    RichText::new(format!("↑ {}", info.latest_tag))
                                        .font(FontId::new(10.5, FontFamily::Monospace))
                                        .color(TEXT_PRIMARY),
                                )
                                .fill(BG_SURFACE)
                                .stroke(Stroke::new(1.0_f32, BORDER_STRONG))
                                .rounding(Rounding::same(6.0))
                                .min_size(Vec2::new(0.0, 24.0));
                                let resp = ui.add(upd_btn).on_hover_text(lang.pick(
                                    "Доступно обновление на GitHub Releases — открыть",
                                    "New release available on GitHub — click to open",
                                ));
                                if resp.clicked() {
                                    open_url(&info.release_url);
                                }
                            }
                        }

                        // Remaining drag area between tabs and controls
                        let avail = ui.available_size();
                        if avail.x > 12.0 {
                            let (_, r) = ui.allocate_exact_size(
                                Vec2::new(avail.x, 22.0),
                                Sense::drag(),
                            );
                            if r.drag_started() {
                                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                            }
                        }
                    });
                });
            });
    }

    fn nav_pill(&mut self, ui: &mut egui::Ui, tab: Tab, label: &str) {
        let active = self.tab == tab;
        let fill = if active { TEXT_PRIMARY } else { BG_SURFACE };
        let fg = if active { BG_CANVAS } else { TEXT_SECONDARY };
        let btn = ui.add(
            egui::Button::new(
                RichText::new(label)
                    .font(FontId::new(12.5, FontFamily::Proportional))
                    .color(fg),
            )
            .fill(fill)
            .stroke(Stroke::new(
                1.0_f32,
                if active { TEXT_PRIMARY } else { BORDER_SUBTLE },
            ))
            .rounding(Rounding::same(7.0))
            .min_size(Vec2::new(0.0, 26.0)),
        );
        if btn.clicked() {
            self.tab = tab;
            if tab == Tab::Clipboard {
                self.focus_search_pending = true;
            }
        }
    }

    fn render_clipboard_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let lang = self.lang();
        let calc_hit: Option<CalcResult> = calc::evaluate_with_lang(&self.search_query, lang);
        let timer_hit: Option<ParsedTimer> = if calc_hit.is_none() {
            parse_timer_command_with_lang(&self.search_query, lang)
        } else {
            None
        };

        // Unified Command / Search bar
        Frame::none()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, BORDER_STRONG))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::symmetric(12.0, 8.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(">")
                            .font(FontId::new(15.0, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                    );
                    let search_id = Id::new("monobar_search_input");
                    let te = egui::TextEdit::singleline(&mut self.search_query)
                        .id(search_id)
                        .frame(false)
                        .desired_width(ui.available_width() - 36.0)
                        .font(FontId::new(14.0, FontFamily::Proportional))
                        .hint_text(
                            RichText::new(lang.pick(
                                "Поиск по буферу, калькулятор (2450 * 0.85) или таймер (15m чай)...",
                                "Search clipboard, calculate (2450 * 0.85), or start timer (15m tea)...",
                            ))
                            .color(TEXT_MUTED),
                        );
                    let resp = ui.add(te);
                    if self.focus_search_pending {
                        resp.request_focus();
                        self.focus_search_pending = false;
                    }

                    if !self.search_query.is_empty() {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("×")
                                        .font(FontId::new(14.0, FontFamily::Monospace))
                                        .color(TEXT_SECONDARY),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE),
                            )
                            .clicked()
                        {
                            self.search_query.clear();
                            self.focus_search_pending = true;
                        }
                    }
                });
            });

        // Instant Calc / Timer result banner
        if let Some(ref cr) = calc_hit {
            ui.add_space(6.0);
            Frame::none()
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.0_f32, TEXT_PRIMARY))
                .rounding(Rounding::same(9.0))
                .inner_margin(Margin::symmetric(14.0, 9.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let left_w = (ui.available_width() - 156.0).max(160.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(left_w, 26.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.label(
                                    RichText::new("=")
                                        .font(FontId::new(16.0, FontFamily::Monospace))
                                        .color(TEXT_MUTED),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&cr.formatted)
                                            .font(FontId::new(18.0, FontFamily::Monospace))
                                            .color(TEXT_PRIMARY)
                                            .strong(),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend),
                                );
                                ui.add_space(8.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&cr.detail)
                                            .font(FontId::new(11.5, FontFamily::Monospace))
                                            .color(TEXT_MUTED),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&cr.detail);
                            },
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(lang.pick("Enter — скопировать", "Enter — copy"))
                                            .font(FontId::new(11.5, FontFamily::Monospace))
                                            .color(BG_CANVAS),
                                    )
                                    .fill(TEXT_PRIMARY)
                                    .rounding(Rounding::same(6.0)),
                                )
                                .clicked()
                            {
                                let _ = write_text_to_clipboard(&self.state, &cr.formatted);
                                self.show_toast(format!(
                                    "{}: {}",
                                    lang.pick("Скопировано", "Copied"),
                                    cr.formatted
                                ));
                            }
                        });
                    });
                });
        } else if let Some(ref pt) = timer_hit {
            ui.add_space(6.0);
            Frame::none()
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.0_f32, TEXT_PRIMARY))
                .rounding(Rounding::same(9.0))
                .inner_margin(Margin::symmetric(14.0, 9.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let left_w = (ui.available_width() - 156.0).max(160.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(left_w, 26.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "{} {}",
                                            lang.pick("Таймер", "Timer"),
                                            pt.display
                                        ))
                                        .font(FontId::new(16.0, FontFamily::Monospace))
                                        .color(TEXT_PRIMARY)
                                        .strong(),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend),
                                );
                                ui.add_space(8.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&pt.label)
                                            .font(FontId::new(13.0, FontFamily::Proportional))
                                            .color(TEXT_SECONDARY),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&pt.label);
                            },
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(lang.pick("Enter — запустить", "Enter — start"))
                                            .font(FontId::new(11.5, FontFamily::Monospace))
                                            .color(BG_CANVAS),
                                    )
                                    .fill(TEXT_PRIMARY)
                                    .rounding(Rounding::same(6.0)),
                                )
                                .clicked()
                            {
                                self.start_timer(pt.clone());
                                self.search_query.clear();
                            }
                        });
                    });
                });
        }

        ui.add_space(8.0);

        // Filter chips + count
        let (mut all_clips, auto_paste) = self
            .state
            .data
            .lock()
            .map(|d| (d.clips.clone(), d.settings.auto_paste))
            .unwrap_or_default();

        let query_lower = self.search_query.trim().to_lowercase();
        let clip_filter = self.clip_filter;
        let matches_clip = |c: &ClipEntry| -> bool {
            let kind_ok = match clip_filter {
                ClipFilter::All => true,
                ClipFilter::Pinned => c.pinned,
                ClipFilter::Text => matches!(c.content, ClipContent::Text { .. }),
                ClipFilter::Links => matches!(
                    c.content,
                    ClipContent::Text {
                        kind: TextKind::Link { .. },
                        ..
                    }
                ),
                ClipFilter::Images => matches!(c.content, ClipContent::Image { .. }),
                ClipFilter::Files => matches!(c.content, ClipContent::Files { .. }),
            };
            if !kind_ok {
                return false;
            }
            if query_lower.is_empty() {
                return true;
            }
            match &c.content {
                ClipContent::Text { text, .. } => {
                    text.to_lowercase().contains(&query_lower)
                        || c.source_app.to_lowercase().contains(&query_lower)
                }
                ClipContent::Image { width, height, .. } => {
                    format!("{}x{}", width, height).contains(&query_lower)
                        || "картинка скриншот image png".contains(&query_lower)
                        || c.source_app.to_lowercase().contains(&query_lower)
                }
                ClipContent::Files { paths } => {
                    paths.iter().any(|p| p.to_lowercase().contains(&query_lower))
                        || c.source_app.to_lowercase().contains(&query_lower)
                }
            }
        };

        let filtered_ids: Vec<u64> = all_clips
            .iter()
            .filter(|c| matches_clip(c))
            .map(|c| c.id)
            .collect();

        // Keep selection valid
        if !filtered_ids.is_empty()
            && !self
                .selected_clip_id
                .map(|sid| filtered_ids.contains(&sid))
                .unwrap_or(false)
        {
            self.selected_clip_id = Some(filtered_ids[0]);
        } else if filtered_ids.is_empty() {
            self.selected_clip_id = None;
        }

        // Keyboard navigation & Enter action (only when visible and revealed)
        let mut enter_action = false;
        let mut shift_enter_action = false;
        let mut move_delta: isize = 0;
        let mut toggle_pin_sel = false;
        let mut delete_sel = false;

        if self.state.visible.load(Ordering::Relaxed) && !self.pending_reveal {
            ctx.input(|i| {
                if i.key_pressed(Key::ArrowDown) {
                    move_delta = 1;
                } else if i.key_pressed(Key::ArrowUp) {
                    move_delta = -1;
                } else if i.key_pressed(Key::Enter) {
                    if i.modifiers.shift {
                        shift_enter_action = true;
                    } else {
                        enter_action = true;
                    }
                } else if i.modifiers.ctrl && i.key_pressed(Key::P) {
                    toggle_pin_sel = true;
                } else if i.modifiers.ctrl && i.key_pressed(Key::D) {
                    delete_sel = true;
                }
            });
        }

        if move_delta != 0 && !filtered_ids.is_empty() {
            let cur_idx = self
                .selected_clip_id
                .and_then(|sid| filtered_ids.iter().position(|id| *id == sid))
                .unwrap_or(0) as isize;
            let next_idx = (cur_idx + move_delta).clamp(0, filtered_ids.len() as isize - 1) as usize;
            self.selected_clip_id = Some(filtered_ids[next_idx]);
            self.scroll_to_selected = true;
        }

        if enter_action {
            if let Some(cr) = calc_hit {
                let _ = write_text_to_clipboard(&self.state, &cr.formatted);
                self.show_toast(format!(
                    "{}: {}",
                    lang.pick("Скопировано", "Copied"),
                    cr.formatted
                ));
            } else if let Some(pt) = timer_hit {
                self.start_timer(pt);
                self.search_query.clear();
            } else if let Some(sel) = self
                .selected_clip_id
                .and_then(|sid| all_clips.iter().find(|c| c.id == sid))
                .cloned()
            {
                self.execute_copy_or_paste(&sel, false, auto_paste);
            }
        } else if shift_enter_action {
            if let Some(sel) = self
                .selected_clip_id
                .and_then(|sid| all_clips.iter().find(|c| c.id == sid))
                .cloned()
            {
                self.execute_copy_or_paste(&sel, true, auto_paste);
            }
        }

        if toggle_pin_sel {
            if let Some(sid) = self.selected_clip_id {
                if let Ok(mut d) = self.state.data.lock() {
                    if let Some(c) = d.clips.iter_mut().find(|c| c.id == sid) {
                        c.pinned = !c.pinned;
                        self.state.mark_dirty();
                    }
                }
                if let Some(c) = all_clips.iter_mut().find(|c| c.id == sid) {
                    c.pinned = !c.pinned;
                }
            }
        }

        if delete_sel {
            if let Some(sid) = self.selected_clip_id {
                let next_sel = filtered_ids.iter().position(|id| *id == sid).and_then(|pos| {
                    if pos + 1 < filtered_ids.len() {
                        Some(filtered_ids[pos + 1])
                    } else if pos > 0 {
                        Some(filtered_ids[pos - 1])
                    } else {
                        None
                    }
                });
                if let Ok(mut d) = self.state.data.lock() {
                    d.remove_clip(sid);
                    self.state.mark_dirty();
                }
                all_clips.retain(|c| c.id != sid);
                self.image_cache.remove(&sid);
                self.selected_clip_id = next_sel;
            }
        }

        let filtered: Vec<&ClipEntry> = all_clips.iter().filter(|c| matches_clip(c)).collect();
        if !filtered.is_empty()
            && !self
                .selected_clip_id
                .map(|sid| filtered.iter().any(|c| c.id == sid))
                .unwrap_or(false)
        {
            self.selected_clip_id = Some(filtered[0].id);
        } else if filtered.is_empty() {
            self.selected_clip_id = None;
        }

        // Filter row
        ui.horizontal(|ui| {
            for f in ClipFilter::ALL {
                let active = self.clip_filter == f;
                let btn = ui.add(
                    egui::Button::new(
                        RichText::new(f.label(lang))
                            .font(FontId::new(11.5, FontFamily::Proportional))
                            .color(if active { BG_CANVAS } else { TEXT_SECONDARY }),
                    )
                    .fill(if active { TEXT_PRIMARY } else { BG_SURFACE })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if active { TEXT_PRIMARY } else { BORDER_SUBTLE },
                    ))
                    .rounding(Rounding::same(6.0))
                    .min_size(Vec2::new(0.0, 22.0)),
                );
                if btn.clicked() {
                    self.clip_filter = f;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        filtered.len(),
                        lang.pick("записей", "items")
                    ))
                    .font(FontId::new(11.0, FontFamily::Monospace))
                    .color(TEXT_MUTED),
                );
            });
        });

        ui.add_space(8.0);

        // Split pane: list (55%) | preview (45%)
        let total_w = ui.available_width();
        let avail_h = ui.available_height();
        let left_w = (total_w * 0.54).floor();
        let right_w = (total_w - left_w - 10.0).max(200.0);

        ui.horizontal_top(|ui| {
            // Left list
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, avail_h),
                Layout::top_down(Align::Min),
                |ui| {
                    Frame::none()
                        .fill(BG_CARD)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::same(6.0))
                        .show(ui, |ui| {
                            ui.set_min_height(avail_h - 14.0);
                            if filtered.is_empty() {
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        RichText::new(if all_clips.is_empty() {
                                            lang.pick(
                                                "Буфер пока пуст.\nСкопируй что-нибудь (Ctrl+C), и оно появится здесь.",
                                                "Clipboard is empty.\nCopy something (Ctrl+C) and it will appear here.",
                                            )
                                        } else {
                                            lang.pick("Ничего не найдено", "Nothing found")
                                        })
                                        .color(TEXT_MUTED)
                                        .font(FontId::new(13.0, FontFamily::Proportional)),
                                    );
                                });
                            } else {
                                egui::ScrollArea::vertical()
                                    .id_salt("clip_list_scroll")
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        for entry in &filtered {
                                            let is_sel = self.selected_clip_id == Some(entry.id);
                                            let row_resp = self.render_clip_row(ui, entry, is_sel, lang);
                                            if is_sel && self.scroll_to_selected {
                                                row_resp.scroll_to_me(Some(Align::Center));
                                                self.scroll_to_selected = false;
                                            }
                                            if row_resp.clicked() {
                                                self.selected_clip_id = Some(entry.id);
                                            }
                                            if row_resp.double_clicked() {
                                                self.execute_copy_or_paste(entry, false, auto_paste);
                                            }
                                        }
                                    });
                            }
                        });
                },
            );

            ui.add_space(10.0);

            // Right preview pane
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, avail_h),
                Layout::top_down(Align::Min),
                |ui| {
                    let selected_entry = self
                        .selected_clip_id
                        .and_then(|sid| filtered.iter().find(|c| c.id == sid))
                        .map(|c| (*c).clone());

                    Frame::none()
                        .fill(BG_CARD)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::same(12.0))
                        .show(ui, |ui| {
                            ui.set_min_height(avail_h - 26.0);
                            ui.set_min_width(right_w - 26.0);
                            if let Some(entry) = selected_entry {
                                self.render_clip_preview(ui, ctx, &entry, auto_paste, lang);
                            } else {
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        RichText::new(lang.pick(
                                            "Выбери элемент для предпросмотра",
                                            "Select an item to preview",
                                        ))
                                        .color(TEXT_MUTED),
                                    );
                                });
                            }
                        });
                },
            );
        });
    }

    fn render_clip_row(
        &self,
        ui: &mut egui::Ui,
        entry: &ClipEntry,
        selected: bool,
        lang: Lang,
    ) -> egui::Response {
        let fill = if selected { BG_HOVER } else { BG_CARD };
        let stroke = if selected {
            Stroke::new(1.0_f32, BORDER_STRONG)
        } else {
            Stroke::new(1.0_f32, Color32::TRANSPARENT)
        };

        let resp = Frame::none()
            .fill(fill)
            .stroke(stroke)
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(10.0, 7.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    // Kind badge / color swatch
                    match &entry.content {
                        ClipContent::Text { kind, .. } => match kind {
                            TextKind::Color { rgba, .. } => {
                                let (swatch_rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                ui.painter().rect_filled(
                                    swatch_rect,
                                    Rounding::same(4.0),
                                    Color32::from_rgba_unmultiplied(
                                        rgba[0], rgba[1], rgba[2], rgba[3],
                                    ),
                                );
                                ui.painter().rect_stroke(
                                    swatch_rect,
                                    Rounding::same(4.0),
                                    Stroke::new(1.0_f32, BORDER_STRONG),
                                );
                            }
                            TextKind::Link { .. } => Self::badge(ui, "URL"),
                            TextKind::Code => Self::badge(ui, "{ }"),
                            TextKind::Plain => Self::badge(ui, "TXT"),
                        },
                        ClipContent::Image { .. } => Self::badge(ui, "IMG"),
                        ClipContent::Files { .. } => Self::badge(ui, "FILE"),
                    }

                    ui.add_space(4.0);

                    // Single-line summary
                    let preview_line = match &entry.content {
                        ClipContent::Text { text, .. } => {
                            let one_line: String = text
                                .lines()
                                .map(|l| l.trim())
                                .filter(|l| !l.is_empty())
                                .collect::<Vec<_>>()
                                .join(" ");
                            truncate_chars(&one_line, 120)
                        }
                        ClipContent::Image {
                            width,
                            height,
                            size_bytes,
                            ..
                        } => format!(
                            "{} {}×{} · {}",
                            lang.pick("Скриншот", "Image"),
                            width,
                            height,
                            format_bytes(*size_bytes)
                        ),
                        ClipContent::Files { paths } => {
                            if paths.len() == 1 {
                                let name = Path::new(&paths[0])
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or(&paths[0]);
                                truncate_chars(name, 120)
                            } else {
                                format!("{} {}", paths.len(), lang.pick("файлов", "files"))
                            }
                        }
                    };

                    let col_w = ui.available_width().max(80.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(col_w, 0.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(preview_line)
                                        .font(FontId::new(12.5, FontFamily::Proportional))
                                        .color(if selected { TEXT_PRIMARY } else { TEXT_SECONDARY }),
                                )
                                .truncate(),
                            );
                            ui.horizontal(|ui| {
                                if entry.pinned {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new("PIN")
                                                .font(FontId::new(9.5, FontFamily::Monospace))
                                                .color(TEXT_PRIMARY),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Extend),
                                    );
                                }
                                let rel = format_relative_time(entry.created_at, lang);
                                if !entry.source_app.is_empty() {
                                    let src_w = (ui.available_width() - 74.0).max(40.0);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(src_w, 14.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&entry.source_app)
                                                        .font(FontId::new(10.0, FontFamily::Monospace))
                                                        .color(TEXT_MUTED),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                }
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(rel)
                                            .font(FontId::new(10.0, FontFamily::Monospace))
                                            .color(TEXT_MUTED),
                                    )
                                    .truncate(),
                                );
                            });
                        },
                    );
                });
            })
            .response
            .interact(Sense::click());

        ui.add_space(2.0);
        resp
    }

    fn badge(ui: &mut egui::Ui, label: &str) {
        Frame::none()
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .rounding(Rounding::same(5.0))
            .inner_margin(Margin::symmetric(5.0, 2.0))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(label)
                        .font(FontId::new(10.0, FontFamily::Monospace))
                        .color(TEXT_SECONDARY),
                );
            });
    }

    fn render_clip_preview(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        entry: &ClipEntry,
        auto_paste: bool,
        lang: Lang,
    ) {
        // Header action buttons (wrap cleanly at narrow widths; no duplicate Copy button)
        ui.horizontal_wrapped(|ui| {
            let primary_lbl = if auto_paste {
                lang.pick("Вставить", "Paste")
            } else {
                lang.pick("Копировать", "Copy")
            };
            let primary_tip = if auto_paste {
                lang.pick("Вставить в прошлое окно (Enter)", "Paste into previous window (Enter)")
            } else {
                lang.pick("Копировать в буфер (Enter)", "Copy to clipboard (Enter)")
            };
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(primary_lbl)
                            .font(FontId::new(11.5, FontFamily::Proportional))
                            .color(BG_CANVAS),
                    )
                    .fill(TEXT_PRIMARY)
                    .rounding(Rounding::same(6.0)),
                )
                .on_hover_text(primary_tip)
                .clicked()
            {
                self.execute_copy_or_paste(entry, false, auto_paste);
            }

            if auto_paste {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(lang.pick("Копировать", "Copy"))
                                .font(FontId::new(11.5, FontFamily::Proportional))
                                .color(TEXT_PRIMARY),
                        )
                        .fill(BG_SURFACE)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(6.0)),
                    )
                    .clicked()
                {
                    self.execute_copy_or_paste(entry, false, false);
                }
            }

            let pin_lbl = if entry.pinned {
                lang.pick("Открепить", "Unpin")
            } else {
                lang.pick("Закрепить", "Pin")
            };
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(pin_lbl)
                            .font(FontId::new(11.0, FontFamily::Proportional))
                            .color(if entry.pinned { BG_CANVAS } else { TEXT_SECONDARY }),
                    )
                    .fill(if entry.pinned { TEXT_PRIMARY } else { BG_SURFACE })
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(6.0)),
                )
                .clicked()
            {
                if let Ok(mut d) = self.state.data.lock() {
                    if let Some(c) = d.clips.iter_mut().find(|c| c.id == entry.id) {
                        c.pinned = !c.pinned;
                        self.state.mark_dirty();
                    }
                }
            }

            if ui
                .add(
                    egui::Button::new(
                        RichText::new(lang.pick("Удалить", "Delete"))
                            .font(FontId::new(11.0, FontFamily::Proportional))
                            .color(TEXT_MUTED),
                    )
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(6.0)),
                )
                .clicked()
            {
                if let Ok(mut d) = self.state.data.lock() {
                    d.remove_clip(entry.id);
                    self.state.mark_dirty();
                }
                self.image_cache.remove(&entry.id);
                ctx.request_repaint();
            }
        });

        ui.add_space(10.0);

        // Content body
        let footer_h = 24.0;
        let body_h = (ui.available_height() - footer_h - 8.0).max(80.0);

        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), body_h),
            Layout::top_down(Align::Min),
            |ui| match &entry.content {
                ClipContent::Text { text, kind } => {
                    if let TextKind::Color { rgba, hex } = kind {
                        let (swatch_rect, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 92.0),
                            Sense::hover(),
                        );
                        ui.painter().rect_filled(
                            swatch_rect,
                            Rounding::same(8.0),
                            Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3]),
                        );
                        ui.painter().rect_stroke(
                            swatch_rect,
                            Rounding::same(8.0),
                            Stroke::new(1.0_f32, BORDER_STRONG),
                        );
                        ui.add_space(10.0);

                        let rgb_str = format!("rgb({}, {}, {})", rgba[0], rgba[1], rgba[2]);
                        let (h, s, l) = rgba_to_hsl(*rgba);
                        let hsl_str = format!("hsl({}, {}%, {}%)", h, s, l);
                        for (lbl, val) in [("HEX", hex.as_str()), ("RGB", &rgb_str), ("HSL", &hsl_str)] {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(lbl)
                                        .font(FontId::new(11.5, FontFamily::Monospace))
                                        .color(TEXT_MUTED),
                                );
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(val)
                                                .font(FontId::new(13.0, FontFamily::Monospace))
                                                .color(TEXT_PRIMARY),
                                        )
                                        .fill(BG_SURFACE)
                                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                        .rounding(Rounding::same(6.0)),
                                    )
                                    .clicked()
                                {
                                    let _ = write_text_to_clipboard(&self.state, val);
                                    self.show_toast(format!(
                                        "{}: {}",
                                        lang.pick("Скопировано", "Copied"),
                                        val
                                    ));
                                }
                            });
                            ui.add_space(4.0);
                        }
                    } else {
                        let is_code = matches!(kind, TextKind::Code | TextKind::Link { .. });
                        let font = if is_code {
                            FontId::new(12.5, FontFamily::Monospace)
                        } else {
                            FontId::new(13.0, FontFamily::Proportional)
                        };
                        egui::ScrollArea::vertical()
                            .id_salt("clip_preview_text")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(text).font(font).color(TEXT_PRIMARY))
                                        .wrap()
                                        .selectable(true),
                                );
                            });
                    }
                }
                ClipContent::Image {
                    filename,
                    width,
                    height,
                    size_bytes,
                    ..
                } => {
                    const MAX_IMAGE_CACHE: usize = 24;
                    let now = Instant::now();
                    if let Some((last_used, _)) = self.image_cache.get_mut(&entry.id) {
                        *last_used = now;
                    } else {
                        if self.image_cache.len() >= MAX_IMAGE_CACHE {
                            if let Some(oldest_id) = self
                                .image_cache
                                .iter()
                                .min_by_key(|(_, (t, _))| *t)
                                .map(|(id, _)| *id)
                            {
                                self.image_cache.remove(&oldest_id);
                            }
                        }
                        let path = BarData::images_dir().join(filename);
                        let loaded = decode_png_to_rgba(&path).map(|(w, h, rgba)| {
                            let img =
                                ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                            ctx.load_texture(
                                format!("clip_img_{}", entry.id),
                                img,
                                TextureOptions::LINEAR,
                            )
                        });
                        self.image_cache.insert(entry.id, (now, loaded));
                    }
                    let tex_opt = self.image_cache.get(&entry.id).and_then(|(_, t)| t.as_ref());
                    if let Some(tex) = tex_opt {
                        let max_w = ui.available_width();
                        let max_h = (ui.available_height() - 28.0).max(60.0);
                        let aspect = (*width as f32).max(1.0) / (*height as f32).max(1.0);
                        let mut draw_w = max_w;
                        let mut draw_h = draw_w / aspect;
                        if draw_h > max_h {
                            draw_h = max_h;
                            draw_w = draw_h * aspect;
                        }
                        ui.image(egui::load::SizedTexture::new(tex.id(), Vec2::new(draw_w, draw_h)));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "{}×{} px · {}",
                                width,
                                height,
                                format_bytes(*size_bytes)
                            ))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                        );
                    } else {
                        ui.label(
                            RichText::new(lang.pick(
                                "Файл изображения не найден на диске",
                                "Image file not found on disk",
                            ))
                            .color(TEXT_MUTED),
                        );
                    }
                }
                ClipContent::Files { paths } => {
                    egui::ScrollArea::vertical()
                        .id_salt("clip_preview_files")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for p in paths {
                                Frame::none()
                                    .fill(BG_SURFACE)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .rounding(Rounding::same(6.0))
                                    .inner_margin(Margin::symmetric(8.0, 5.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(p)
                                                    .font(FontId::new(11.5, FontFamily::Monospace))
                                                    .color(TEXT_PRIMARY),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(p);
                                    });
                                ui.add_space(4.0);
                            }
                        });
                }
            },
        );

        ui.add_space(6.0);
        // Footer metadata
        ui.horizontal(|ui| {
            let meta = match &entry.content {
                ClipContent::Text { text, .. } => format!(
                    "{} {} · {} {}",
                    text.chars().count(),
                    lang.pick("симв.", "chars"),
                    text.lines().count().max(1),
                    lang.pick("стр.", "lines")
                ),
                ClipContent::Image { width, height, .. } => format!("PNG {}×{}", width, height),
                ClipContent::Files { paths } => {
                    format!("{} {}", paths.len(), lang.pick("объект(ов)", "item(s)"))
                }
            };
            let half_w = (ui.available_width() * 0.48).max(80.0);
            ui.allocate_ui_with_layout(
                Vec2::new(half_w, 16.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(meta)
                                .font(FontId::new(10.5, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        )
                        .truncate(),
                    );
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let src = if entry.source_app.is_empty() {
                    format_relative_time(entry.created_at, lang)
                } else {
                    format!(
                        "{} · {}",
                        entry.source_app,
                        format_relative_time(entry.created_at, lang)
                    )
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(&src)
                            .font(FontId::new(10.5, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                    )
                    .truncate(),
                )
                .on_hover_text(src);
            });
        });
    }

    fn render_notes_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        let mut add_page = false;
        let mut delete_page_id: Option<u64> = None;

        // Top note-page tabs
        let pages: Vec<(u64, String)> = self
            .state
            .data
            .lock()
            .map(|d| d.notes.iter().map(|n| (n.id, n.title.clone())).collect())
            .unwrap_or_default();

        if !pages.iter().any(|(id, _)| *id == self.active_note_id) {
            if let Some((first_id, _)) = pages.first() {
                self.active_note_id = *first_id;
            }
        }

        ui.horizontal(|ui| {
            let controls_w = if pages.len() > 1 { 150.0 } else { 36.0 };
            let tabs_w = (ui.available_width() - controls_w).max(140.0);
            ui.allocate_ui_with_layout(
                Vec2::new(tabs_w, 26.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("note_tabs_scroll")
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                        )
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (pid, title) in &pages {
                                    let active = *pid == self.active_note_id;
                                    if self.editing_note_title == Some(*pid) {
                                        let resp = ui.add(
                                            egui::TextEdit::singleline(&mut self.note_title_buf)
                                                .id(Id::new(("note_title_edit", *pid)))
                                                .desired_width(110.0)
                                                .font(FontId::new(12.0, FontFamily::Proportional)),
                                        );
                                        if self.focus_note_title_pending {
                                            resp.request_focus();
                                            self.focus_note_title_pending = false;
                                        } else if resp.lost_focus()
                                            || ui.input(|i| i.key_pressed(Key::Enter))
                                        {
                                            let new_title = self.note_title_buf.trim().to_string();
                                            if !new_title.is_empty() {
                                                if let Ok(mut d) = self.state.data.lock() {
                                                    if let Some(n) =
                                                        d.notes.iter_mut().find(|n| n.id == *pid)
                                                    {
                                                        n.title = new_title;
                                                        self.state.mark_dirty();
                                                    }
                                                }
                                            }
                                            self.editing_note_title = None;
                                        }
                                    } else {
                                        let btn = ui.add(
                                            egui::Button::new(
                                                RichText::new(title)
                                                    .font(FontId::new(
                                                        12.0,
                                                        FontFamily::Proportional,
                                                    ))
                                                    .color(if active {
                                                        BG_CANVAS
                                                    } else {
                                                        TEXT_SECONDARY
                                                    }),
                                            )
                                            .fill(if active { TEXT_PRIMARY } else { BG_SURFACE })
                                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                            .rounding(Rounding::same(6.0)),
                                        );
                                        if btn.clicked() {
                                            self.active_note_id = *pid;
                                        }
                                        if btn.double_clicked() {
                                            self.editing_note_title = Some(*pid);
                                            self.note_title_buf = title.clone();
                                            self.focus_note_title_pending = true;
                                        }
                                    }
                                }
                            });
                        });
                },
            );

            if ui
                .add(
                    egui::Button::new(
                        RichText::new("+")
                            .font(FontId::new(13.0, FontFamily::Monospace))
                            .color(TEXT_PRIMARY),
                    )
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(6.0)),
                )
                .on_hover_text(lang.pick(
                    "Новая страница (двойной клик по вкладке — переименовать)",
                    "New page (double-click tab to rename)",
                ))
                .clicked()
            {
                add_page = true;
            }

            if pages.len() > 1 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(lang.pick("Удалить лист", "Delete page"))
                                    .font(FontId::new(11.0, FontFamily::Proportional))
                                    .color(TEXT_MUTED),
                            )
                            .fill(BG_SURFACE)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .rounding(Rounding::same(6.0)),
                        )
                        .clicked()
                    {
                        delete_page_id = Some(self.active_note_id);
                    }
                });
            }
        });

        if add_page {
            if let Ok(mut d) = self.state.data.lock() {
                let id = d.alloc_id();
                let n = d.notes.len() + 1;
                d.notes.push(NotePage {
                    id,
                    title: format!("{} {}", lang.pick("Заметка", "Note"), n),
                    content: String::new(),
                    updated_at: Local::now(),
                });
                self.active_note_id = id;
                self.state.mark_dirty();
            }
        }
        if let Some(del_id) = delete_page_id {
            if let Ok(mut d) = self.state.data.lock() {
                if d.notes.len() > 1 {
                    d.notes.retain(|n| n.id != del_id);
                    self.active_note_id = d.notes[0].id;
                    self.state.mark_dirty();
                }
            }
        }

        ui.add_space(8.0);

        let total_w = ui.available_width();
        let avail_h = ui.available_height();
        let editor_w = (total_w * 0.63).floor();
        let todo_w = (total_w - editor_w - 10.0).max(200.0);

        ui.horizontal_top(|ui| {
            // Left: Scratchpad editor
            ui.allocate_ui_with_layout(
                Vec2::new(editor_w, avail_h),
                Layout::top_down(Align::Min),
                |ui| {
                    Frame::none()
                        .fill(BG_CARD)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::same(12.0))
                        .show(ui, |ui| {
                            ui.set_min_height((avail_h - 26.0).max(140.0));
                            let mut text_buf = self
                                .state
                                .data
                                .lock()
                                .ok()
                                .and_then(|d| {
                                    d.notes
                                        .iter()
                                        .find(|n| n.id == self.active_note_id)
                                        .map(|n| n.content.clone())
                                })
                                .unwrap_or_default();

                            let scroll_h = (avail_h - 68.0).max(100.0);
                            let mut changed = false;
                            egui::ScrollArea::vertical()
                                .id_salt(("note_editor_scroll", self.active_note_id))
                                .max_height(scroll_h)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    let resp = ui.add(
                                        egui::TextEdit::multiline(&mut text_buf)
                                            .id(Id::new(("note_editor_text", self.active_note_id)))
                                            .frame(false)
                                            .desired_width((editor_w - 28.0).max(120.0))
                                            .min_size(Vec2::new(
                                                (editor_w - 28.0).max(120.0),
                                                scroll_h,
                                            ))
                                            .font(FontId::new(13.0, FontFamily::Monospace))
                                            .hint_text(
                                                RichText::new(lang.pick(
                                                    "Быстрый черновик — пиши мысли, команды, ссылки...",
                                                    "Quick scratchpad — jot down thoughts, commands, links...",
                                                ))
                                                .color(TEXT_MUTED),
                                            ),
                                    );
                                    if resp.changed() {
                                        changed = true;
                                    }
                                });

                            if changed {
                                if let Ok(mut d) = self.state.data.lock() {
                                    if let Some(n) =
                                        d.notes.iter_mut().find(|n| n.id == self.active_note_id)
                                    {
                                        n.content = text_buf.clone();
                                        n.updated_at = Local::now();
                                        self.state.mark_dirty();
                                    }
                                }
                            }

                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} {} · {}",
                                        text_buf.chars().count(),
                                        lang.pick("симв.", "chars"),
                                        lang.pick("сохраняется само", "auto-saved")
                                    ))
                                    .font(FontId::new(10.5, FontFamily::Monospace))
                                    .color(TEXT_MUTED),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(lang.pick("Копировать всё", "Copy all"))
                                                    .font(FontId::new(11.0, FontFamily::Proportional))
                                                    .color(TEXT_SECONDARY),
                                            )
                                            .fill(BG_SURFACE)
                                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                            .rounding(Rounding::same(6.0)),
                                        )
                                        .clicked()
                                    {
                                        let _ = write_text_to_clipboard(&self.state, &text_buf);
                                        self.show_toast(lang.pick("Заметка скопирована", "Note copied"));
                                    }
                                });
                            });
                        });
                },
            );

            ui.add_space(10.0);

            // Right: Quick Todos checklist
            ui.allocate_ui_with_layout(
                Vec2::new(todo_w, avail_h),
                Layout::top_down(Align::Min),
                |ui| {
                    Frame::none()
                        .fill(BG_CARD)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::same(12.0))
                        .show(ui, |ui| {
                            ui.set_min_height(avail_h - 26.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(lang.pick("ЗАДАЧИ", "TO-DO"))
                                        .font(FontId::new(11.0, FontFamily::Monospace))
                                        .color(TEXT_MUTED),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(lang.pick("Очистить готовые", "Clear done"))
                                                    .font(FontId::new(10.5, FontFamily::Proportional))
                                                    .color(TEXT_MUTED),
                                            )
                                            .fill(BG_SURFACE)
                                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                            .rounding(Rounding::same(5.0)),
                                        )
                                        .clicked()
                                    {
                                        if let Ok(mut d) = self.state.data.lock() {
                                            d.todos.retain(|t| !t.done);
                                            self.state.mark_dirty();
                                        }
                                    }
                                });
                            });

                            ui.add_space(6.0);

                            // Add todo input
                            let mut add_todo = false;
                            ui.horizontal(|ui| {
                                let te = ui.add(
                                    egui::TextEdit::singleline(&mut self.new_todo_text)
                                        .desired_width(todo_w - 66.0)
                                        .hint_text(
                                            RichText::new(lang.pick("Новая задача...", "New task..."))
                                                .color(TEXT_MUTED),
                                        ),
                                );
                                if te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                    add_todo = true;
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("+").color(BG_CANVAS),
                                        )
                                        .fill(TEXT_PRIMARY)
                                        .rounding(Rounding::same(6.0)),
                                    )
                                    .clicked()
                                {
                                    add_todo = true;
                                }
                            });

                            if add_todo && !self.new_todo_text.trim().is_empty() {
                                let txt = self.new_todo_text.trim().to_string();
                                self.new_todo_text.clear();
                                if let Ok(mut d) = self.state.data.lock() {
                                    let id = d.alloc_id();
                                    d.todos.insert(
                                        0,
                                        TodoItem {
                                            id,
                                            text: txt,
                                            done: false,
                                        },
                                    );
                                    self.state.mark_dirty();
                                }
                            }

                            ui.add_space(8.0);

                            let todos = self
                                .state
                                .data
                                .lock()
                                .map(|d| d.todos.clone())
                                .unwrap_or_default();

                            let mut toggle_id = None;
                            let mut remove_id = None;
                            let todo_scroll_h = (avail_h - 104.0).max(80.0);

                            egui::ScrollArea::vertical()
                                .id_salt("todo_list_scroll")
                                .max_height(todo_scroll_h)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for item in &todos {
                                        let row_w = ui.available_width();
                                        let text_w = (row_w - 64.0).max(60.0);
                                        ui.horizontal_top(|ui| {
                                            let box_lbl = if item.done { "[x]" } else { "[ ]" };
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new(box_lbl)
                                                            .font(FontId::new(12.0, FontFamily::Monospace))
                                                            .color(if item.done {
                                                                TEXT_MUTED
                                                            } else {
                                                                TEXT_PRIMARY
                                                            }),
                                                    )
                                                    .fill(Color32::TRANSPARENT)
                                                    .stroke(Stroke::NONE),
                                                )
                                                .clicked()
                                            {
                                                toggle_id = Some(item.id);
                                            }

                                            let mut rt = RichText::new(&item.text)
                                                .font(FontId::new(12.5, FontFamily::Proportional))
                                                .color(if item.done {
                                                    TEXT_MUTED
                                                } else {
                                                    TEXT_PRIMARY
                                                });
                                            if item.done {
                                                rt = rt.strikethrough();
                                            }
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(text_w, 0.0),
                                                Layout::top_down(Align::LEFT),
                                                |ui| {
                                                    ui.add(egui::Label::new(rt).wrap());
                                                },
                                            );

                                            ui.with_layout(
                                                Layout::right_to_left(Align::TOP),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new("×")
                                                                    .color(TEXT_MUTED),
                                                            )
                                                            .fill(Color32::TRANSPARENT)
                                                            .stroke(Stroke::NONE),
                                                        )
                                                        .clicked()
                                                    {
                                                        remove_id = Some(item.id);
                                                    }
                                                },
                                            );
                                        });
                                    }
                                });

                            if let Some(tid) = toggle_id {
                                if let Ok(mut d) = self.state.data.lock() {
                                    if let Some(t) = d.todos.iter_mut().find(|t| t.id == tid) {
                                        t.done = !t.done;
                                        self.state.mark_dirty();
                                    }
                                }
                            }
                            if let Some(rid) = remove_id {
                                if let Ok(mut d) = self.state.data.lock() {
                                    d.todos.retain(|t| t.id != rid);
                                    self.state.mark_dirty();
                                }
                            }
                        });
                },
            );
        });
    }

    fn render_timers_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();

        // Quick preset buttons + custom input
        Frame::none()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::same(12.0))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(lang.pick("БЫСТРЫЙ СТАРТ", "QUICK START"))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(6.0);
                    let presets: [(u64, &str); 7] = match lang {
                        Lang::Ru => [
                            (60, "1м"),
                            (300, "5м"),
                            (600, "10м"),
                            (900, "15м"),
                            (1500, "25м"),
                            (2700, "45м"),
                            (3600, "1ч"),
                        ],
                        Lang::En => [
                            (60, "1m"),
                            (300, "5m"),
                            (600, "10m"),
                            (900, "15m"),
                            (1500, "25m"),
                            (2700, "45m"),
                            (3600, "1h"),
                        ],
                    };
                    for (secs, lbl) in presets {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(format!("+{}", lbl))
                                        .font(FontId::new(12.0, FontFamily::Monospace))
                                        .color(TEXT_PRIMARY),
                                )
                                .fill(BG_SURFACE)
                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            self.start_preset_timer(
                                secs,
                                &format!("{} {}", lang.pick("Таймер", "Timer"), lbl),
                            );
                        }
                    }
                });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let te = ui.add(
                        egui::TextEdit::singleline(&mut self.timer_custom_input)
                            .desired_width(ui.available_width() - 120.0)
                            .hint_text(
                                RichText::new(lang.pick(
                                    "Например: 12m пельмени, 1h30m стрим, 18:30 созвон",
                                    "Example: 12m tea, 1h30m stream, 18:30 call",
                                ))
                                .color(TEXT_MUTED),
                            ),
                    );
                    let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let clicked = ui
                        .add(
                            egui::Button::new(
                                RichText::new(lang.pick("Запустить", "Start"))
                                    .font(FontId::new(12.0, FontFamily::Proportional))
                                    .color(BG_CANVAS),
                            )
                            .fill(TEXT_PRIMARY)
                            .rounding(Rounding::same(6.0))
                            .min_size(Vec2::new(100.0, 26.0)),
                        )
                        .clicked();

                    if (enter || clicked) && !self.timer_custom_input.trim().is_empty() {
                        if let Some(parsed) =
                            parse_timer_command_with_lang(&self.timer_custom_input, lang)
                        {
                            self.start_timer(parsed);
                            self.timer_custom_input.clear();
                        } else {
                            self.show_toast(lang.pick(
                                "Формат: 15m чай, 45s или 18:30",
                                "Format: 15m tea, 45s or 18:30",
                            ));
                        }
                    }
                });
            });

        ui.add_space(10.0);

        let timers = self
            .state
            .data
            .lock()
            .map(|d| d.timers.clone())
            .unwrap_or_default();

        let mut toggle_id = None;
        let mut plus_min_id = None;
        let mut reset_id = None;
        let mut delete_id = None;

        let list_h = (ui.available_height() - 120.0).max(120.0);
        egui::ScrollArea::vertical()
            .id_salt("timers_list_scroll")
            .max_height(list_h)
            .show(ui, |ui| {
                if timers.is_empty() {
                    Frame::none()
                        .fill(BG_CARD)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(Margin::same(20.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(lang.pick(
                                        "Активных таймеров нет. Можно запускать прямо из поиска (например: 15m пельмени).",
                                        "No active timers. Start one directly from search (e.g. 15m tea).",
                                    ))
                                    .color(TEXT_MUTED),
                                )
                                .wrap(),
                            );
                        });
                } else {
                    for t in &timers {
                        let border = if t.finished {
                            TEXT_PRIMARY
                        } else {
                            BORDER_SUBTLE
                        };
                        Frame::none()
                            .fill(BG_CARD)
                            .stroke(Stroke::new(1.0_f32, border))
                            .rounding(Rounding::same(10.0))
                            .inner_margin(Margin::symmetric(14.0, 10.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let left_w = (ui.available_width() - 320.0).max(120.0);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(left_w, 0.0),
                                        Layout::top_down(Align::LEFT),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&t.label)
                                                        .font(FontId::new(
                                                            13.5,
                                                            FontFamily::Proportional,
                                                        ))
                                                        .color(TEXT_PRIMARY),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(&t.label);
                                            let sub = if t.finished {
                                                lang.pick("Время вышло!", "Time's up!").to_string()
                                            } else {
                                                format!(
                                                    "{} {} · {}",
                                                    lang.pick("Всего", "Total"),
                                                    format_duration_short(t.total_secs, lang),
                                                    if t.running {
                                                        lang.pick("идёт", "running")
                                                    } else {
                                                        lang.pick("пауза", "paused")
                                                    }
                                                )
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(sub)
                                                        .font(FontId::new(
                                                            11.0,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(if t.finished {
                                                            TEXT_PRIMARY
                                                        } else {
                                                            TEXT_MUTED
                                                        }),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("×").color(TEXT_MUTED),
                                                )
                                                .fill(BG_SURFACE)
                                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                                .rounding(Rounding::same(6.0)),
                                            )
                                            .clicked()
                                        {
                                            delete_id = Some(t.id);
                                        }

                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(lang.pick("Сброс", "Reset"))
                                                        .font(FontId::new(11.0, FontFamily::Proportional))
                                                        .color(TEXT_SECONDARY),
                                                )
                                                .fill(BG_SURFACE)
                                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                                .rounding(Rounding::same(6.0)),
                                            )
                                            .clicked()
                                        {
                                            reset_id = Some(t.id);
                                        }

                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(lang.pick("+1м", "+1m"))
                                                        .font(FontId::new(11.0, FontFamily::Monospace))
                                                        .color(TEXT_SECONDARY),
                                                )
                                                .fill(BG_SURFACE)
                                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                                .rounding(Rounding::same(6.0)),
                                            )
                                            .clicked()
                                        {
                                            plus_min_id = Some(t.id);
                                        }

                                        if !t.finished {
                                            let lbl = if t.running {
                                                lang.pick("Пауза", "Pause")
                                            } else {
                                                lang.pick("Старт", "Start")
                                            };
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new(lbl)
                                                            .font(FontId::new(11.5, FontFamily::Proportional))
                                                            .color(BG_CANVAS),
                                                    )
                                                    .fill(TEXT_PRIMARY)
                                                    .rounding(Rounding::same(6.0)),
                                                )
                                                .clicked()
                                            {
                                                toggle_id = Some(t.id);
                                            }
                                        }

                                        ui.add_space(10.0);
                                        ui.label(
                                            RichText::new(format_countdown_ms(t.remaining_ms))
                                                .font(FontId::new(22.0, FontFamily::Monospace))
                                                .color(TEXT_PRIMARY)
                                                .strong(),
                                        );
                                    });
                                });

                                ui.add_space(6.0);
                                let total_ms = t.total_secs.saturating_mul(1000).max(1) as f32;
                                let frac = (t.remaining_ms as f32 / total_ms).clamp(0.0, 1.0);
                                let (bar_rect, _) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 4.0),
                                    Sense::hover(),
                                );
                                ui.painter()
                                    .rect_filled(bar_rect, Rounding::same(2.0), BAR_EMPTY);
                                let fill_rect = Rect::from_min_size(
                                    bar_rect.min,
                                    Vec2::new(bar_rect.width() * frac, bar_rect.height()),
                                );
                                ui.painter().rect_filled(
                                    fill_rect,
                                    Rounding::same(2.0),
                                    TEXT_PRIMARY,
                                );
                            });
                        ui.add_space(6.0);
                    }
                }
            });

        if toggle_id.is_some() || plus_min_id.is_some() || reset_id.is_some() || delete_id.is_some()
        {
            if let Ok(mut d) = self.state.data.lock() {
                if let Some(id) = toggle_id {
                    if let Some(t) = d.timers.iter_mut().find(|t| t.id == id) {
                        t.running = !t.running;
                        self.state.mark_dirty();
                    }
                }
                if let Some(id) = plus_min_id {
                    if let Some(t) = d.timers.iter_mut().find(|t| t.id == id) {
                        t.remaining_ms = t.remaining_ms.saturating_add(60_000);
                        t.total_secs = t.total_secs.saturating_add(60);
                        t.finished = false;
                        t.running = true;
                        self.state.mark_dirty();
                    }
                }
                if let Some(id) = reset_id {
                    if let Some(t) = d.timers.iter_mut().find(|t| t.id == id) {
                        t.remaining_ms = t.total_secs.saturating_mul(1000);
                        t.running = false;
                        t.finished = false;
                        self.state.mark_dirty();
                    }
                }
                if let Some(id) = delete_id {
                    d.timers.retain(|t| t.id != id);
                    self.state.mark_dirty();
                }
            }
        }

        ui.add_space(8.0);

        // Stopwatch card
        Frame::none()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::symmetric(14.0, 10.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(lang.pick("СЕКУНДОМЕР", "STOPWATCH"))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(format_stopwatch_ms(self.stopwatch.elapsed_ms()))
                            .font(FontId::new(22.0, FontFamily::Monospace))
                            .color(TEXT_PRIMARY)
                            .strong(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(lang.pick("Сброс", "Reset"))
                                        .font(FontId::new(11.5, FontFamily::Proportional))
                                        .color(TEXT_SECONDARY),
                                )
                                .fill(BG_SURFACE)
                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            self.stopwatch.reset();
                        }

                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(lang.pick("Круг", "Lap"))
                                        .font(FontId::new(11.5, FontFamily::Proportional))
                                        .color(TEXT_SECONDARY),
                                )
                                .fill(BG_SURFACE)
                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            self.stopwatch.record_lap();
                        }

                        let sw_lbl = if self.stopwatch.is_running() {
                            lang.pick("Пауза", "Pause")
                        } else {
                            lang.pick("Старт", "Start")
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(sw_lbl)
                                        .font(FontId::new(11.5, FontFamily::Proportional))
                                        .color(BG_CANVAS),
                                )
                                .fill(TEXT_PRIMARY)
                                .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            self.stopwatch.toggle();
                        }
                    });
                });

                if !self.stopwatch.laps.is_empty() {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let total = self.stopwatch.laps.len();
                        for (idx, lap_ms) in self.stopwatch.laps.iter().take(6).enumerate() {
                            Frame::none()
                                .fill(BG_SURFACE)
                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                .rounding(Rounding::same(5.0))
                                .inner_margin(Margin::symmetric(7.0, 3.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "#{} {}",
                                            total - idx,
                                            format_stopwatch_ms(*lap_ms)
                                        ))
                                        .font(FontId::new(11.0, FontFamily::Monospace))
                                        .color(TEXT_SECONDARY),
                                    );
                                });
                        }
                    });
                }
            });
    }

    fn render_settings_tab(&mut self, ui: &mut egui::Ui) {
        let mut settings = self
            .state
            .data
            .lock()
            .map(|d| d.settings.clone())
            .unwrap_or_default();
        let mut changed = false;
        let mut reload_hotkey = false;

        let hotkey_err = self
            .state
            .hotkey_status
            .lock()
            .ok()
            .and_then(|r| r.as_ref().err().cloned());

        let lang = settings.lang;
        let mut lang_changed_to: Option<Lang> = None;

        egui::ScrollArea::vertical()
            .id_salt("settings_scroll")
            .show(ui, |ui| {
                // Interface language section
                Frame::none()
                    .fill(BG_CARD)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(lang.pick("ЯЗЫК ИНТЕРФЕЙСА", "INTERFACE LANGUAGE"))
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            for l in Lang::ALL {
                                let active = settings.lang == l;
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(l.display_name())
                                                .font(FontId::new(12.0, FontFamily::Proportional))
                                                .color(if active { BG_CANVAS } else { TEXT_PRIMARY }),
                                        )
                                        .fill(if active { TEXT_PRIMARY } else { BG_SURFACE })
                                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                        .rounding(Rounding::same(6.0)),
                                    )
                                    .clicked()
                                {
                                    settings.lang = l;
                                    changed = true;
                                    lang_changed_to = Some(l);
                                }
                            }
                        });
                    });

                ui.add_space(10.0);

                // Global hotkey section
                Frame::none()
                    .fill(BG_CARD)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(lang.pick(
                                "ГЛОБАЛЬНАЯ КЛАВИША ВЫЗОВА",
                                "GLOBAL HOTKEY",
                            ))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                        );
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            for preset in HotkeyPreset::ALL {
                                let active = settings.hotkey == preset;
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(preset.label())
                                                .font(FontId::new(12.0, FontFamily::Monospace))
                                                .color(if active { BG_CANVAS } else { TEXT_PRIMARY }),
                                        )
                                        .fill(if active { TEXT_PRIMARY } else { BG_SURFACE })
                                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                        .rounding(Rounding::same(6.0)),
                                    )
                                    .clicked()
                                {
                                    settings.hotkey = preset;
                                    changed = true;
                                    reload_hotkey = true;
                                }
                            }
                        });
                        if let Some(err) = hotkey_err {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(err)
                                    .font(FontId::new(11.5, FontFamily::Proportional))
                                    .color(TEXT_PRIMARY),
                            );
                        }
                    });

                ui.add_space(10.0);

                // Behavior toggles
                Frame::none()
                    .fill(BG_CARD)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(lang.pick("ПОВЕДЕНИЕ", "BEHAVIOR"))
                                .font(FontId::new(11.0, FontFamily::Monospace))
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(8.0);

                        if ui
                            .checkbox(
                                &mut settings.auto_paste,
                                lang.pick(
                                    "Авто-вставка (Ctrl+V) в прошлое окно по Enter / двойному клику",
                                    "Auto-paste (Ctrl+V) into previous window on Enter / double-click",
                                ),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .checkbox(
                                &mut settings.auto_hide_on_blur,
                                lang.pick(
                                    "Скрывать окно при клике мимо (кроме режима PIN)",
                                    "Hide window when clicking outside (unless pinned)",
                                ),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .checkbox(
                                &mut settings.capture_images,
                                lang.pick(
                                    "Сохранять скриншоты и изображения из буфера",
                                    "Capture screenshots and images from clipboard",
                                ),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .checkbox(
                                &mut settings.sound_on_timer,
                                lang.pick(
                                    "Звуковой сигнал по окончании таймера",
                                    "Play chime when a timer finishes",
                                ),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.horizontal(|ui| {
                            if ui
                                .checkbox(
                                    &mut self.autostart_cached,
                                    lang.pick(
                                        "Запускать вместе с Windows (свёрнутым в трей)",
                                        "Launch with Windows (minimized to tray)",
                                    ),
                                )
                                .changed()
                            {
                                match set_autostart(self.autostart_cached) {
                                    Ok(()) => self.show_toast(if self.autostart_cached {
                                        lang.pick("Автозапуск включён", "Autostart enabled")
                                    } else {
                                        lang.pick("Автозапуск отключён", "Autostart disabled")
                                    }),
                                    Err(e) => {
                                        self.autostart_cached = is_autostart_enabled();
                                        self.show_toast(e);
                                    }
                                }
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(lang.pick("Тест звука", "Test sound"))
                                                .font(FontId::new(11.0, FontFamily::Proportional))
                                                .color(TEXT_SECONDARY),
                                        )
                                        .fill(BG_SURFACE)
                                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                        .rounding(Rounding::same(6.0)),
                                    )
                                    .clicked()
                                {
                                    play_chime_wav(&self.chime_wav);
                                }
                            });
                        });

                        if ui
                            .checkbox(
                                &mut settings.check_updates,
                                lang.pick(
                                    "Тихая проверка обновлений (бейдж в шапке без всплывающих окон)",
                                    "Silent update check (subtle top-bar badge, no popups)",
                                ),
                            )
                            .changed()
                        {
                            changed = true;
                        }

                        // Inline update status & manual check row
                        let upd = self.updater.snapshot();
                        ui.add_space(6.0);
                        Frame::none()
                            .fill(BG_SURFACE)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(Margin::symmetric(10.0, 8.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let status_txt = if upd.checking {
                                        lang.pick(
                                            "Проверка GitHub Releases…",
                                            "Checking GitHub Releases…",
                                        )
                                        .to_string()
                                    } else if let Some(ref info) = upd.info {
                                        if info.is_newer {
                                            format!(
                                                "{} {} ({} v{})",
                                                lang.pick("Доступен релиз", "Release available"),
                                                info.latest_tag,
                                                lang.pick("текущая", "current"),
                                                env!("CARGO_PKG_VERSION")
                                            )
                                        } else {
                                            format!(
                                                "v{} · {}",
                                                env!("CARGO_PKG_VERSION"),
                                                lang.pick("актуальная версия", "up to date")
                                            )
                                        }
                                    } else if upd.last_error.is_some() {
                                        lang.pick(
                                            "Не удалось проверить обновления",
                                            "Could not reach GitHub",
                                        )
                                        .to_string()
                                    } else {
                                        format!("v{}", env!("CARGO_PKG_VERSION"))
                                    };
                                    let has_newer =
                                        upd.info.as_ref().map(|i| i.is_newer).unwrap_or(false);
                                    let reserve = if has_newer { 275.0 } else { 100.0 };
                                    let status_w = (ui.available_width() - reserve).max(120.0);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(status_w, 20.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&status_txt)
                                                        .font(FontId::new(
                                                            11.5,
                                                            FontFamily::Monospace,
                                                        ))
                                                        .color(TEXT_SECONDARY),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(&status_txt);
                                        },
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add_enabled(
                                                !upd.checking,
                                                egui::Button::new(
                                                    RichText::new(
                                                        lang.pick("Проверить", "Check now"),
                                                    )
                                                    .font(FontId::new(
                                                        11.0,
                                                        FontFamily::Proportional,
                                                    ))
                                                    .color(if upd.checking {
                                                        TEXT_MUTED
                                                    } else {
                                                        TEXT_PRIMARY
                                                    }),
                                                )
                                                .fill(BG_CARD)
                                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                                .rounding(Rounding::same(6.0)),
                                            )
                                            .clicked()
                                        {
                                            self.updater.check_now();
                                        }
                                        if let Some(ref info) = upd.info {
                                            if info.is_newer {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(lang.pick(
                                                                "Открыть релиз",
                                                                "Open release",
                                                            ))
                                                            .font(FontId::new(
                                                                11.0,
                                                                FontFamily::Proportional,
                                                            ))
                                                            .color(BG_CANVAS)
                                                            .strong(),
                                                        )
                                                        .fill(TEXT_PRIMARY)
                                                        .rounding(Rounding::same(6.0)),
                                                    )
                                                    .clicked()
                                                {
                                                    open_url(&info.release_url);
                                                }
                                                let skipped =
                                                    info.latest_tag == settings.skipped_update_tag;
                                                if !skipped
                                                    && ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new(
                                                                    lang.pick("Скрыть", "Skip"),
                                                                )
                                                                .font(FontId::new(
                                                                    11.0,
                                                                    FontFamily::Proportional,
                                                                ))
                                                                .color(TEXT_SECONDARY),
                                                            )
                                                            .fill(BG_CARD)
                                                            .stroke(Stroke::new(
                                                                1.0_f32,
                                                                BORDER_SUBTLE,
                                                            ))
                                                            .rounding(Rounding::same(6.0)),
                                                        )
                                                        .clicked()
                                                {
                                                    settings.skipped_update_tag =
                                                        info.latest_tag.clone();
                                                    changed = true;
                                                }
                                            }
                                        }
                                    });
                                });
                            });

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(lang.pick(
                                    "Лимит истории буфера:",
                                    "Clipboard history limit:",
                                ))
                                .color(TEXT_SECONDARY),
                            );
                            for lim in [100usize, 200, 500] {
                                let active = settings.max_history == lim;
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(lim.to_string())
                                                .font(FontId::new(11.5, FontFamily::Monospace))
                                                .color(if active { BG_CANVAS } else { TEXT_PRIMARY }),
                                        )
                                        .fill(if active { TEXT_PRIMARY } else { BG_SURFACE })
                                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                        .rounding(Rounding::same(6.0)),
                                    )
                                    .clicked()
                                {
                                    settings.max_history = lim;
                                    changed = true;
                                }
                            }
                        });
                    });

                ui.add_space(10.0);

                // Ignored apps & data actions
                Frame::none()
                    .fill(BG_CARD)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::same(14.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(lang.pick(
                                "ПРИВАТНОСТЬ И ДАННЫЕ",
                                "PRIVACY & DATA",
                            ))
                            .font(FontId::new(11.0, FontFamily::Monospace))
                            .color(TEXT_MUTED),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(lang.pick(
                                "Игнорировать копирования из процессов:",
                                "Ignore clipboard copies from processes:",
                            ))
                            .font(FontId::new(12.0, FontFamily::Proportional))
                            .color(TEXT_SECONDARY),
                        );
                        ui.add_space(4.0);

                        let mut remove_app = None;
                        ui.horizontal_wrapped(|ui| {
                            for app in &settings.ignored_apps {
                                Frame::none()
                                    .fill(BG_SURFACE)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .rounding(Rounding::same(5.0))
                                    .inner_margin(Margin::symmetric(7.0, 3.0))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(app)
                                                    .font(FontId::new(11.0, FontFamily::Monospace))
                                                    .color(TEXT_SECONDARY),
                                            );
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new("×").color(TEXT_MUTED),
                                                    )
                                                    .fill(Color32::TRANSPARENT)
                                                    .stroke(Stroke::NONE),
                                                )
                                                .clicked()
                                            {
                                                remove_app = Some(app.clone());
                                            }
                                        });
                                    });
                            }
                        });
                        if let Some(a) = remove_app {
                            settings.ignored_apps.remove(&a);
                            changed = true;
                        }

                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_ignored_app)
                                    .desired_width(220.0)
                                    .hint_text(RichText::new("process.exe").color(TEXT_MUTED)),
                            );
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(lang.pick("Добавить", "Add"))
                                            .color(TEXT_PRIMARY),
                                    )
                                    .fill(BG_SURFACE)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .rounding(Rounding::same(6.0)),
                                )
                                .clicked()
                            {
                                let clean = self.new_ignored_app.trim().to_lowercase();
                                if !clean.is_empty() {
                                    settings.ignored_apps.insert(clean);
                                    self.new_ignored_app.clear();
                                    changed = true;
                                }
                            }
                        });

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(lang.pick(
                                            "Открыть папку данных",
                                            "Open data folder",
                                        ))
                                        .color(TEXT_PRIMARY),
                                    )
                                    .fill(BG_SURFACE)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .rounding(Rounding::same(6.0)),
                                )
                                .clicked()
                            {
                                let dir = BarData::data_dir();
                                let _ = std::fs::create_dir_all(&dir);
                                let _ = std::process::Command::new("explorer").arg(dir).spawn();
                            }

                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(lang.pick(
                                            "Очистить незакреплённый буфер",
                                            "Clear unpinned history",
                                        ))
                                        .color(TEXT_SECONDARY),
                                    )
                                    .fill(BG_SURFACE)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .rounding(Rounding::same(6.0)),
                                )
                                .clicked()
                            {
                                if let Ok(mut d) = self.state.data.lock() {
                                    d.clear_unpinned();
                                    self.state.mark_dirty();
                                }
                                self.image_cache.clear();
                                self.show_toast(lang.pick(
                                    "Незакреплённая история очищена",
                                    "Unpinned history cleared",
                                ));
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("monobar v{}", env!("CARGO_PKG_VERSION")))
                                        .font(FontId::new(11.0, FontFamily::Monospace))
                                        .color(TEXT_MUTED),
                                );
                            });
                        });
                    });
            });

        if changed {
            if let Ok(mut d) = self.state.data.lock() {
                d.settings = settings;
                d.prune_history();
                self.image_cache
                    .retain(|id, _| d.clips.iter().any(|c| c.id == *id));
                self.state.mark_dirty();
            }
            if let Some(new_lang) = lang_changed_to {
                if let Some(ref tray) = self.tray {
                    tray.set_lang(new_lang);
                }
                self.last_tooltip_update = Instant::now() - Duration::from_secs(20);
            }
            if reload_hotkey {
                self.state.reload_hotkey();
            }
        }
    }
}

impl eframe::App for MonobarApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG_CANVAS.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events_and_tray(ctx);

        if ctx.input(|i| i.viewport().close_requested()) && !self.force_quit {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.set_visible(ctx, false);
        }

        let mut is_vis = self.state.visible.load(Ordering::Relaxed);
        let is_pinned = self.state.pinned.load(Ordering::Relaxed);

        // Detect visibility transition triggered from tray/hotkey/single-instance thread:
        // render 1 fresh UI frame while still hidden, then reveal on the very next frame so
        // DWM never flashes a stale/black OpenGL back-buffer.
        if self.startup_stage >= 2 {
            if is_vis && !self.pending_reveal && (!self.was_visible || !is_window_visible(self.hwnd)) {
                self.was_visible = true;
                self.pending_reveal = true;
                self.shown_at = Instant::now();
                self.dwm_applied = false;
            } else if !is_vis && self.was_visible {
                self.was_visible = false;
                self.pending_reveal = false;
                self.repaint_burst = 0;
                hide_hwnd(self.hwnd);
            } else if self.pending_reveal && is_vis {
                self.pending_reveal = false;
                show_hwnd_on_cursor_monitor(self.hwnd, is_pinned);
                apply_dwm_style(self.hwnd);
                self.shown_at = Instant::now();
                self.dwm_applied = true;
                self.repaint_burst = 3;
                if self.tab == Tab::Clipboard {
                    self.focus_search_pending = true;
                }
            }
        }

        // eframe 0.29 always calls window.set_visible(true) right after Frame 0.
        // Always paint full UI on Frame 0 (even when --minimized, parked offscreen) so
        // the GL swapchain is immediately valid and never solid black.
        let mut force_render_frame = false;
        if self.startup_stage == 0 {
            force_render_frame = true;
            if self.hide_after_first_frame {
                self.startup_stage = 2;
                self.hide_after_first_frame = false;
                self.was_visible = false;
                self.state.visible.store(false, Ordering::Relaxed);
                is_vis = false;
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            } else {
                self.startup_stage = 1;
                ctx.request_repaint();
            }
        } else if self.startup_stage == 1 {
            self.startup_stage = 2;
            show_hwnd_on_cursor_monitor(self.hwnd, is_pinned);
            apply_dwm_style(self.hwnd);
            self.shown_at = Instant::now();
            self.dwm_applied = true;
            self.was_visible = true;
            self.repaint_burst = 2;
            if self.tab == Tab::Clipboard {
                self.focus_search_pending = true;
            }
        }

        if is_vis && !self.pending_reveal && !self.dwm_applied {
            apply_dwm_style(self.hwnd);
            self.dwm_applied = true;
        }

        if is_vis && !self.pending_reveal {
            // Auto-hide when clicking outside (unless pinned)
            let auto_hide = self
                .state
                .data
                .lock()
                .map(|d| d.settings.auto_hide_on_blur)
                .unwrap_or(true);
            if auto_hide && !is_pinned && self.shown_at.elapsed() > Duration::from_millis(380) {
                let fg = get_foreground_hwnd();
                if fg != 0 && fg != self.hwnd {
                    self.set_visible(ctx, false);
                    is_vis = false;
                }
            }
        }

        if is_vis && !self.pending_reveal {
            // Esc handling: cancel note rename / clear search first, then hide only if not typing
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                if self.editing_note_title.is_some() {
                    self.editing_note_title = None;
                } else if self.tab == Tab::Clipboard && !self.search_query.is_empty() {
                    self.search_query.clear();
                    self.focus_search_pending = true;
                } else if !ctx.wants_keyboard_input() {
                    self.set_visible(ctx, false);
                    is_vis = false;
                }
            } else if self.editing_note_title.is_none() {
                // Quick tab switching with Ctrl+1..4
                ctx.input(|i| {
                    if i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.shift {
                        if i.key_pressed(Key::Num1) {
                            self.tab = Tab::Clipboard;
                            self.focus_search_pending = true;
                        } else if i.key_pressed(Key::Num2) {
                            self.tab = Tab::Notes;
                        } else if i.key_pressed(Key::Num3) {
                            self.tab = Tab::Timers;
                        } else if i.key_pressed(Key::Num4) {
                            self.tab = Tab::Settings;
                        }
                    }
                });
            }

            handle_frameless_resize(ctx);
        }

        if !is_vis && !force_render_frame {
            return;
        }

        if let Some((_, t)) = &self.status_toast {
            if t.elapsed() > Duration::from_secs(3) {
                self.status_toast = None;
            }
        }

        self.render_top_bar(ctx);

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(BG_CANVAS)
                    .inner_margin(Margin::symmetric(16.0, 12.0)),
            )
            .show(ctx, |ui| {
                match self.tab {
                    Tab::Clipboard => self.render_clipboard_tab(ui, ctx),
                    Tab::Notes => self.render_notes_tab(ui),
                    Tab::Timers => self.render_timers_tab(ui),
                    Tab::Settings => self.render_settings_tab(ui),
                }

                // Bottom-right subtle toast overlay
                if let Some((ref msg, _)) = self.status_toast {
                    egui::Area::new(Id::new("monobar_toast"))
                        .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -14.0))
                        .show(ctx, |ui| {
                            Frame::none()
                                .fill(TEXT_PRIMARY)
                                .rounding(Rounding::same(7.0))
                                .inner_margin(Margin::symmetric(12.0, 6.0))
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(msg)
                                                .font(FontId::new(11.5, FontFamily::Proportional))
                                                .color(BG_CANVAS),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Extend),
                                    );
                                });
                        });
                }
            });

        // Request next frame cleanly without ever scheduling repaints while hidden
        if self.startup_stage < 2 || self.pending_reveal {
            if self.pending_reveal {
                wake_hidden_hwnd(self.hwnd);
            }
            ctx.request_repaint();
        } else if self.repaint_burst > 0 {
            self.repaint_burst -= 1;
            ctx.request_repaint();
        } else if is_vis && self.state.visible.load(Ordering::Relaxed) {
            let sw_fast = self.tab == Tab::Timers && self.stopwatch.is_running();
            ctx.request_repaint_after(Duration::from_millis(if sw_fast { 50 } else { 200 }));
        }
    }
}

fn configure_fonts_and_style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "inter".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/Inter-Regular.ttf")).into(),
    );
    fonts.font_data.insert(
        "jetbrains".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf")).into(),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "inter".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "jetbrains".to_owned());
    ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_CANVAS;
    visuals.panel_fill = BG_CANVAS;
    visuals.extreme_bg_color = BG_CARD;
    visuals.faint_bg_color = BG_SURFACE;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    visuals.widgets.active.bg_fill = Color32::from_rgb(45, 45, 52);
    visuals.selection.bg_fill = Color32::from_rgb(240, 240, 245);
    visuals.selection.stroke = Stroke::new(1.0_f32, BG_CANVAS);
    visuals.window_rounding = Rounding::same(12.0);
    ctx.set_visuals(visuals);
}

fn handle_frameless_resize(ctx: &egui::Context) {
    let rect = ctx.screen_rect();
    let border = 6.0;
    let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
    let primary_down = ctx.input(|i| i.pointer.primary_pressed());

    if let Some(pos) = pointer_pos {
        let left = pos.x < rect.left() + border;
        let right = pos.x > rect.right() - border;
        let top = pos.y < rect.top() + border;
        let bottom = pos.y > rect.bottom() - border;

        let dir = match (left, right, top, bottom) {
            (true, false, true, false) => Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe)),
            (false, true, true, false) => Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw)),
            (true, false, false, true) => Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw)),
            (false, true, false, true) => Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe)),
            (true, false, false, false) => Some((ResizeDirection::West, CursorIcon::ResizeHorizontal)),
            (false, true, false, false) => Some((ResizeDirection::East, CursorIcon::ResizeHorizontal)),
            (false, false, true, false) => Some((ResizeDirection::North, CursorIcon::ResizeVertical)),
            (false, false, false, true) => Some((ResizeDirection::South, CursorIcon::ResizeVertical)),
            _ => None,
        };

        if let Some((resize_dir, cursor)) = dir {
            ctx.set_cursor_icon(cursor);
            if primary_down {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(resize_dir));
            }
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}
