use eframe::egui;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::clipboard::{SharedState, UiEvent};
use crate::i18n::Lang;
use crate::win_api::{
    get_foreground_hwnd, get_system_dpi, hide_hwnd, is_external_paste_target, is_window_visible,
    wake_hidden_hwnd,
};

pub enum TrayAction {
    OpenNotes,
    OpenDataFolder,
    Quit,
}

pub struct AppTray {
    tray: TrayIcon,
    rx: Receiver<TrayAction>,
    item_open: MenuItem,
    item_notes: MenuItem,
    item_folder: MenuItem,
    item_quit: MenuItem,
}

impl AppTray {
    pub fn new(
        ctx: egui::Context,
        shared: Arc<SharedState>,
        hwnd: isize,
        lang: Lang,
    ) -> Result<Self, String> {
        let menu = Menu::new();
        let item_open = MenuItem::new(lang.pick("Открыть mono.bar", "Open mono.bar"), true, None);
        let item_notes = MenuItem::new(lang.pick("Заметки (Scratchpad)", "Notes (Scratchpad)"), true, None);
        let item_folder = MenuItem::new(lang.pick("Папка данных", "Data folder"), true, None);
        let item_quit = MenuItem::new(lang.pick("Выход", "Quit"), true, None);

        let id_open = item_open.id().clone();
        let id_notes = item_notes.id().clone();
        let id_folder = item_folder.id().clone();
        let id_quit = item_quit.id().clone();

        let _ = menu.append(&item_open);
        let _ = menu.append(&item_notes);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_folder);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let icon = if get_system_dpi() <= 96 {
            let rgba = include_bytes!("../assets/icon_16.rgba").to_vec();
            Icon::from_rgba(rgba, 16, 16).map_err(|e| e.to_string())?
        } else {
            let rgba = include_bytes!("../assets/icon_32.rgba").to_vec();
            Icon::from_rgba(rgba, 32, 32).map_err(|e| e.to_string())?
        };
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(lang.pick("mono.bar — быстрая панель", "mono.bar — quick bar"))
            .with_icon(icon)
            .build()
            .map_err(|e| e.to_string())?;

        let (tx, rx) = mpsc::channel::<TrayAction>();

        let ctx_icon = ctx.clone();
        let sh_icon = shared.clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let fg = get_foreground_hwnd();
                let open_and_focused = is_window_visible(hwnd) && fg == hwnd;
                if open_and_focused {
                    sh_icon.visible.store(false, Ordering::Relaxed);
                    hide_hwnd(hwnd);
                } else {
                    if is_external_paste_target(fg, hwnd) {
                        sh_icon.last_external_hwnd.store(fg, Ordering::Relaxed);
                    }
                    sh_icon.push_event(UiEvent::ShowPopup);
                    sh_icon.visible.store(true, Ordering::Relaxed);
                    wake_hidden_hwnd(hwnd);
                    ctx_icon.request_repaint();
                }
            }
        }));

        let ctx_menu = ctx;
        let sh_menu = shared;
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == id_open {
                sh_menu.push_event(UiEvent::ShowPopup);
                sh_menu.visible.store(true, Ordering::Relaxed);
                wake_hidden_hwnd(hwnd);
                ctx_menu.request_repaint();
            } else if event.id == id_notes {
                let _ = tx.send(TrayAction::OpenNotes);
                sh_menu.push_event(UiEvent::ShowPopup);
                sh_menu.visible.store(true, Ordering::Relaxed);
                wake_hidden_hwnd(hwnd);
                ctx_menu.request_repaint();
            } else if event.id == id_folder {
                let _ = tx.send(TrayAction::OpenDataFolder);
                if sh_menu.visible.load(Ordering::Relaxed) {
                    ctx_menu.request_repaint();
                } else {
                    wake_hidden_hwnd(hwnd);
                }
            } else if event.id == id_quit {
                let _ = tx.send(TrayAction::Quit);
                if sh_menu.visible.load(Ordering::Relaxed) {
                    ctx_menu.request_repaint();
                } else {
                    wake_hidden_hwnd(hwnd);
                }
            }
        }));

        Ok(Self {
            tray,
            rx,
            item_open,
            item_notes,
            item_folder,
            item_quit,
        })
    }

    pub fn set_lang(&self, lang: Lang) {
        self.item_open.set_text(lang.pick("Открыть mono.bar", "Open mono.bar"));
        self.item_notes.set_text(lang.pick("Заметки (Scratchpad)", "Notes (Scratchpad)"));
        self.item_folder.set_text(lang.pick("Папка данных", "Data folder"));
        self.item_quit.set_text(lang.pick("Выход", "Quit"));
        let _ = self
            .tray
            .set_tooltip(Some(lang.pick("mono.bar — быстрая панель", "mono.bar — quick bar")));
    }

    pub fn set_tooltip(&self, text: &str) {
        let _ = self.tray.set_tooltip(Some(text));
    }

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(a) = self.rx.try_recv() {
            actions.push(a);
        }
        actions
    }
}
