use crate::i18n::Lang;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextKind {
    Plain,
    Link { domain: String },
    Color { rgba: [u8; 4], hex: String },
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipContent {
    Text {
        text: String,
        kind: TextKind,
    },
    Image {
        filename: String,
        width: u32,
        height: u32,
        size_bytes: u64,
        hash: u64,
    },
    Files {
        paths: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipEntry {
    pub id: u64,
    pub created_at: DateTime<Local>,
    pub pinned: bool,
    pub source_app: String,
    pub content: ClipContent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotePage {
    pub id: u64,
    pub title: String,
    pub content: String,
    pub updated_at: DateTime<Local>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: u64,
    pub text: String,
    pub done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimerEntry {
    pub id: u64,
    pub label: String,
    pub total_secs: u64,
    pub remaining_ms: u64,
    pub running: bool,
    pub finished: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HotkeyPreset {
    AltSpace,
    AltV,
    CtrlShiftV,
    CtrlAltV,
    WinShiftV,
}

impl HotkeyPreset {
    pub const ALL: [HotkeyPreset; 5] = [
        HotkeyPreset::AltSpace,
        HotkeyPreset::AltV,
        HotkeyPreset::CtrlShiftV,
        HotkeyPreset::CtrlAltV,
        HotkeyPreset::WinShiftV,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            HotkeyPreset::AltSpace => "Alt+Space",
            HotkeyPreset::AltV => "Alt+V",
            HotkeyPreset::CtrlShiftV => "Ctrl+Shift+V",
            HotkeyPreset::CtrlAltV => "Ctrl+Alt+V",
            HotkeyPreset::WinShiftV => "Win+Shift+V",
        }
    }

    /// Returns Win32 (modifiers, virtual_key) for RegisterHotKey (without MOD_NOREPEAT).
    pub fn win32_mods_vk(&self) -> (u32, u32) {
        const MOD_ALT: u32 = 0x0001;
        const MOD_CONTROL: u32 = 0x0002;
        const MOD_SHIFT: u32 = 0x0004;
        const MOD_WIN: u32 = 0x0008;
        const VK_SPACE: u32 = 0x20;
        const VK_V: u32 = 0x56;

        match self {
            HotkeyPreset::AltSpace => (MOD_ALT, VK_SPACE),
            HotkeyPreset::AltV => (MOD_ALT, VK_V),
            HotkeyPreset::CtrlShiftV => (MOD_CONTROL | MOD_SHIFT, VK_V),
            HotkeyPreset::CtrlAltV => (MOD_CONTROL | MOD_ALT, VK_V),
            HotkeyPreset::WinShiftV => (MOD_WIN | MOD_SHIFT, VK_V),
        }
    }
}

fn default_ignored_apps() -> BTreeSet<String> {
    [
        "keepass.exe",
        "keepassxc.exe",
        "bitwarden.exe",
        "1password.exe",
        "lastpass.exe",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

fn default_true() -> bool {
    true
}

fn default_max_history() -> usize {
    200
}

fn default_hotkey() -> HotkeyPreset {
    HotkeyPreset::AltSpace
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarSettings {
    #[serde(default = "default_hotkey")]
    pub hotkey: HotkeyPreset,
    #[serde(default = "default_true")]
    pub auto_paste: bool,
    #[serde(default = "default_true")]
    pub auto_hide_on_blur: bool,
    #[serde(default = "default_true")]
    pub capture_images: bool,
    #[serde(default = "default_true")]
    pub sound_on_timer: bool,
    #[serde(default = "default_max_history")]
    pub max_history: usize,
    #[serde(default = "default_ignored_apps")]
    pub ignored_apps: BTreeSet<String>,
    #[serde(default)]
    pub lang: Lang,
    #[serde(default = "default_true")]
    pub check_updates: bool,
    #[serde(default)]
    pub skipped_update_tag: String,
}

impl Default for BarSettings {
    fn default() -> Self {
        Self {
            hotkey: HotkeyPreset::AltSpace,
            auto_paste: true,
            auto_hide_on_blur: true,
            capture_images: true,
            sound_on_timer: true,
            max_history: 200,
            ignored_apps: default_ignored_apps(),
            lang: Lang::default(),
            check_updates: true,
            skipped_update_tag: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarData {
    pub next_id: u64,
    #[serde(default)]
    pub clips: Vec<ClipEntry>,
    #[serde(default)]
    pub notes: Vec<NotePage>,
    #[serde(default)]
    pub todos: Vec<TodoItem>,
    #[serde(default)]
    pub timers: Vec<TimerEntry>,
    #[serde(default)]
    pub settings: BarSettings,
    #[serde(skip)]
    pub loaded_unreadable: bool,
}

impl Default for BarData {
    fn default() -> Self {
        let settings = BarSettings::default();
        let draft_title = settings.lang.pick("Черновик", "Scratchpad").to_string();
        Self {
            next_id: 2,
            clips: Vec::new(),
            notes: vec![NotePage {
                id: 1,
                title: draft_title,
                content: String::new(),
                updated_at: Local::now(),
            }],
            todos: Vec::new(),
            timers: Vec::new(),
            settings,
            loaded_unreadable: false,
        }
    }
}

impl BarData {
    pub fn data_dir() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("monobar")
    }

    pub fn data_file() -> PathBuf {
        Self::data_dir().join("data.json")
    }

    pub fn images_dir() -> PathBuf {
        Self::data_dir().join("images")
    }

    pub fn load() -> Self {
        // Remove any orphaned `_tmp_*.png` left behind by an interrupted image capture
        if let Ok(entries) = fs::read_dir(Self::images_dir()) {
            for e in entries.flatten() {
                if let Some(name) = e.file_name().to_str() {
                    if name.starts_with("_tmp_") && name.ends_with(".png") {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
        let path = Self::data_file();
        if path.exists() {
            if let Ok(raw) = fs::read_to_string(&path) {
                let clean = raw.trim_start_matches('\u{feff}');
                if let Ok(mut parsed) = serde_json::from_str::<BarData>(clean) {
                    if parsed.notes.is_empty() {
                        let id = parsed.alloc_id();
                        let title = parsed
                            .settings
                            .lang
                            .pick("Черновик", "Scratchpad")
                            .to_string();
                        parsed.notes.push(NotePage {
                            id,
                            title,
                            content: String::new(),
                            updated_at: Local::now(),
                        });
                    }
                    return parsed;
                }
            }
            // Do not overwrite an existing unreadable/locked/corrupt data file
            let mut def = Self::default();
            def.loaded_unreadable = true;
            return def;
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let target = Self::data_file();
        if self.loaded_unreadable && target.exists() {
            return Err("Refusing to overwrite unreadable existing data.json".to_string());
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::win_api::atomic_write(&target, json.as_bytes()).map_err(|e| e.to_string())
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }

    /// Adds a new clip (deduplicating matching content by moving to top and preserving pin state).
    /// Returns the assigned/updated clip ID.
    pub fn add_clip(&mut self, content: ClipContent, source_app: String) -> u64 {
        let now = Local::now();

        let existing_idx = self.clips.iter().position(|c| match (&c.content, &content) {
            (ClipContent::Text { text: a, .. }, ClipContent::Text { text: b, .. }) => a == b,
            (ClipContent::Image { hash: a, .. }, ClipContent::Image { hash: b, .. }) => a == b,
            (ClipContent::Files { paths: a }, ClipContent::Files { paths: b }) => a == b,
            _ => false,
        });

        if let Some(idx) = existing_idx {
            let mut entry = self.clips.remove(idx);
            entry.created_at = now;
            if !source_app.is_empty() {
                entry.source_app = source_app;
            }
            // If a duplicate image was newly written to disk, remove the unused duplicate file
            if let (
                ClipContent::Image { filename: kept, .. },
                ClipContent::Image { filename: new_file, .. },
            ) = (&entry.content, &content)
            {
                if kept != new_file {
                    let _ = fs::remove_file(Self::images_dir().join(new_file));
                }
            }
            let id = entry.id;
            self.clips.insert(0, entry);
            self.prune_history();
            return id;
        }

        let id = self.alloc_id();
        self.clips.insert(
            0,
            ClipEntry {
                id,
                created_at: now,
                pinned: false,
                source_app,
                content,
            },
        );
        self.prune_history();
        id
    }

    pub fn remove_clip(&mut self, id: u64) {
        if let Some(pos) = self.clips.iter().position(|c| c.id == id) {
            let removed = self.clips.remove(pos);
            if let ClipContent::Image { filename, .. } = removed.content {
                let _ = fs::remove_file(Self::images_dir().join(filename));
            }
        }
    }

    pub fn clear_unpinned(&mut self) {
        let mut to_delete = Vec::new();
        self.clips.retain(|c| {
            if c.pinned {
                true
            } else {
                if let ClipContent::Image { filename, .. } = &c.content {
                    to_delete.push(filename.clone());
                }
                false
            }
        });
        for fname in to_delete {
            let _ = fs::remove_file(Self::images_dir().join(fname));
        }
    }

    pub fn prune_history(&mut self) {
        let limit = self.settings.max_history.max(10);
        let mut unpinned_seen = 0usize;
        let mut to_delete = Vec::new();

        self.clips.retain(|c| {
            if c.pinned {
                return true;
            }
            unpinned_seen += 1;
            if unpinned_seen <= limit {
                true
            } else {
                if let ClipContent::Image { filename, .. } = &c.content {
                    to_delete.push(filename.clone());
                }
                false
            }
        });

        for fname in to_delete {
            let _ = fs::remove_file(Self::images_dir().join(fname));
        }
    }
}

pub fn classify_text(text: &str) -> TextKind {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return TextKind::Plain;
    }

    // 1. Color detection (single-line)
    if !trimmed.contains('\n') && trimmed.len() <= 40 {
        if let Some((rgba, hex)) = parse_color(trimmed) {
            return TextKind::Color { rgba, hex };
        }
    }

    // 2. Link detection (single-line URL)
    if !trimmed.contains('\n') && !trimmed.contains(char::is_whitespace) {
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let after_scheme = if lower.starts_with("https://") {
                &trimmed[8..]
            } else {
                &trimmed[7..]
            };
            let host = after_scheme
                .split(&['/', '?', '#'][..])
                .next()
                .unwrap_or("")
                .split('@')
                .next_back()
                .unwrap_or("");
            let domain = host.split(':').next().unwrap_or("").to_string();
            if !domain.is_empty() && domain.contains('.') {
                return TextKind::Link { domain };
            }
        }
    }

    // 3. Code / JSON / structured snippet detection
    let line_count = trimmed.lines().count();
    let has_code_tokens = [
        "fn ", "let ", "const ", "pub ", "impl ", "struct ", "enum ", "def ", "import ",
        "from ", "export ", "function ", "return ", "SELECT ", "INSERT ", "UPDATE ", "=>",
        "::", "</", "/>", "{\n", "[\n",
    ]
    .iter()
    .any(|tok| trimmed.contains(tok));

    let looks_like_json = (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'));

    let indented_lines = trimmed
        .lines()
        .filter(|l| l.starts_with("    ") || l.starts_with('\t'))
        .count();

    if has_code_tokens || (looks_like_json && trimmed.len() > 2) || (line_count >= 3 && indented_lines >= 2) {
        return TextKind::Code;
    }

    TextKind::Plain
}

pub fn parse_color(input: &str) -> Option<([u8; 4], String)> {
    let s = input.trim();
    if let Some(hex_part) = s.strip_prefix('#') {
        if !hex_part.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let rgba = match hex_part.len() {
            3 => {
                let b = hex_part.as_bytes();
                let r = u8::from_str_radix(&format!("{0}{0}", b[0] as char), 16).ok()?;
                let g = u8::from_str_radix(&format!("{0}{0}", b[1] as char), 16).ok()?;
                let bl = u8::from_str_radix(&format!("{0}{0}", b[2] as char), 16).ok()?;
                [r, g, bl, 255]
            }
            6 => {
                let r = u8::from_str_radix(&hex_part[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex_part[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex_part[4..6], 16).ok()?;
                [r, g, b, 255]
            }
            8 => {
                let r = u8::from_str_radix(&hex_part[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex_part[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex_part[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex_part[6..8], 16).ok()?;
                [r, g, b, a]
            }
            _ => return None,
        };
        let hex = if rgba[3] == 255 {
            format!("#{:02X}{:02X}{:02X}", rgba[0], rgba[1], rgba[2])
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", rgba[0], rgba[1], rgba[2], rgba[3])
        };
        return Some((rgba, hex));
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower.strip_prefix("rgb(").and_then(|v| v.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
        if parts.len() == 3 {
            let r: u8 = parts[0].parse().ok()?;
            let g: u8 = parts[1].parse().ok()?;
            let b: u8 = parts[2].parse().ok()?;
            let hex = format!("#{:02X}{:02X}{:02X}", r, g, b);
            return Some(([r, g, b, 255], hex));
        }
    }

    None
}

pub fn rgba_to_hsl(rgba: [u8; 4]) -> (u16, u8, u8) {
    let r = rgba[0] as f32 / 255.0;
    let g = rgba[1] as f32 / 255.0;
    let b = rgba[2] as f32 / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;

    if d == 0.0 {
        return (0, 0, (l * 100.0).round() as u8);
    }

    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };

    let mut h = if (max - r).abs() < f32::EPSILON {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < f32::EPSILON {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h /= 6.0;

    (
        (h * 360.0).round() as u16 % 360,
        (s * 100.0).round() as u8,
        (l * 100.0).round() as u8,
    )
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn format_relative_time(dt: DateTime<Local>, lang: Lang) -> String {
    let now = Local::now();
    let secs = (now - dt).num_seconds().max(0);
    if secs < 60 {
        lang.pick("только что", "just now").to_string()
    } else if secs < 3600 {
        if lang == Lang::Ru {
            format!("{} м назад", secs / 60)
        } else {
            format!("{}m ago", secs / 60)
        }
    } else if dt.date_naive() == now.date_naive() {
        dt.format("%H:%M").to_string()
    } else {
        dt.format("%d.%m %H:%M").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_color() {
        assert_eq!(
            classify_text("#09090b"),
            TextKind::Color {
                rgba: [9, 9, 11, 255],
                hex: "#09090B".to_string()
            }
        );
        assert_eq!(
            classify_text("#f0a"),
            TextKind::Color {
                rgba: [255, 0, 170, 255],
                hex: "#FF00AA".to_string()
            }
        );
        assert_eq!(
            classify_text("rgb(250, 250, 250)"),
            TextKind::Color {
                rgba: [250, 250, 250, 255],
                hex: "#FAFAFA".to_string()
            }
        );
    }

    #[test]
    fn test_classify_link() {
        assert_eq!(
            classify_text("https://github.com/rust-lang/rust?tab=readme"),
            TextKind::Link {
                domain: "github.com".to_string()
            }
        );
        assert_eq!(classify_text("not a link"), TextKind::Plain);
    }

    #[test]
    fn test_classify_code() {
        assert_eq!(
            classify_text("{\"hello\": \"world\", \"ok\": true}"),
            TextKind::Code
        );
        assert_eq!(classify_text("fn main() { println!(\"hi\"); }"), TextKind::Code);
        assert_eq!(classify_text("обычный текст заметки"), TextKind::Plain);
    }

    #[test]
    fn test_dedup_and_prune() {
        let mut data = BarData::default();
        data.settings.max_history = 10;
        let id1 = data.add_clip(
            ClipContent::Text {
                text: "alpha".into(),
                kind: TextKind::Plain,
            },
            "notepad.exe".into(),
        );
        data.clips[0].pinned = true;

        for i in 0..12 {
            data.add_clip(
                ClipContent::Text {
                    text: format!("item {}", i),
                    kind: TextKind::Plain,
                },
                "chrome.exe".into(),
            );
        }

        // Re-adding alpha moves it to top and keeps pinned = true
        let id_dup = data.add_clip(
            ClipContent::Text {
                text: "alpha".into(),
                kind: TextKind::Plain,
            },
            "code.exe".into(),
        );
        assert_eq!(id1, id_dup);
        assert!(data.clips[0].pinned);
        // 1 pinned + 10 unpinned max
        assert_eq!(data.clips.len(), 11);
    }
}
