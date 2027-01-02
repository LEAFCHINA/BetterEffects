//! Machine-local hot-reloaded collaboration preferences (`raid-prefs.json`).
//!
//! Mirrors `crates/bae-model/src/asset/local_paths.rs`: loaded from
//! [`RAID_PREFS_ENV`] (when non-empty) or the configured default path, refreshed
//! at most once every two seconds, accepts a leading UTF-8 BOM, keeps the last
//! valid config on broken JSON, and resets to defaults when deleted.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Environment variable overriding the `raid-prefs.json` location.
pub const RAID_PREFS_ENV: &str = "BAE_RAID_PREFS";
/// Maximum number of tactical ping slices permitted in the radial wheel.
pub const MAX_RADIAL_SLICES: usize = 8;

const RELOAD_INTERVAL: Duration = Duration::from_secs(2);
const DEFAULT_VOLUME: f32 = 0.7;
const DEFAULT_HUD_SCALE: f32 = 1.25;
const DEFAULT_DANMAKU_SCALE: f32 = 1.25;
const DEFAULT_DANMAKU_OPACITY: f32 = 0.90;
const DEFAULT_ANNOTATION_OPACITY: f32 = 1.0;
const DEFAULT_AFK_SECONDS: u32 = 10;
const MIN_AFK_SECONDS: u32 = 3;
const MAX_AFK_SECONDS: u32 = 3600;

static DEFAULT_PREFS: LazyLock<Arc<RaidPrefs>> = LazyLock::new(|| Arc::new(RaidPrefs::default()));
static RAID_PREFS: RwLock<Option<PrefsStore>> = RwLock::new(None);

/// Mouse/modifier trigger for opening the viewer tactical ping wheel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PingTrigger {
    #[default]
    #[serde(rename = "Alt+Middle", alias = "alt_middle", alias = "AltMiddle")]
    AltMiddle,
    #[serde(
        rename = "Ctrl+Alt+Right",
        alias = "ctrl_alt_right",
        alias = "CtrlAltRight"
    )]
    CtrlAltRight,
    #[serde(
        rename = "Alt+Shift+Right",
        alias = "alt_shift_right",
        alias = "AltShiftRight"
    )]
    AltShiftRight,
}

/// One slice in the viewer tactical ping radial wheel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WheelSlice {
    pub id: String,
    pub label_zh: String,
    pub label_en: String,
    pub color: [u8; 3],
}

/// Quick-chat macro supporting localized ZH/EN pairs or legacy plain strings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum QuickMacro {
    Localized { zh: String, en: String },
    Plain(String),
}

impl QuickMacro {
    /// Return the localized text for `zh` mode, falling back to the non-empty variant.
    pub fn text(&self, zh: bool) -> &str {
        match self {
            QuickMacro::Localized { zh: zh_text, en } => {
                if zh {
                    if zh_text.is_empty() { en } else { zh_text }
                } else if en.is_empty() {
                    zh_text
                } else {
                    en
                }
            }
            QuickMacro::Plain(s) => s,
        }
    }
}

/// Keyboard shortcut for opening the floating quick-chat / danmaku input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatHotkey {
    #[default]
    ShiftEnter,
    CtrlEnter,
    Disabled,
}

fn default_true() -> bool {
    true
}

fn default_hud_scale() -> f32 {
    DEFAULT_HUD_SCALE
}

fn default_danmaku_scale() -> f32 {
    DEFAULT_DANMAKU_SCALE
}

fn default_danmaku_opacity() -> f32 {
    DEFAULT_DANMAKU_OPACITY
}

fn default_annotation_opacity() -> f32 {
    DEFAULT_ANNOTATION_OPACITY
}

fn default_afk_seconds() -> u32 {
    DEFAULT_AFK_SECONDS
}

fn clamp_or(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

/// Machine-local user preferences for BAE Raid (never stored in `.bae` or `history.loro`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RaidPrefs {
    pub mute: bool,
    pub volume: f32,
    #[serde(default = "default_hud_scale")]
    pub hud_scale: f32,
    #[serde(default = "default_danmaku_scale")]
    pub danmaku_scale: f32,
    #[serde(default = "default_danmaku_opacity")]
    pub danmaku_opacity: f32,
    #[serde(default = "default_annotation_opacity")]
    pub annotation_opacity: f32,
    pub ping_trigger: PingTrigger,
    pub laptop_trigger: PingTrigger,
    pub toast_on_ping: bool,
    pub show_pins_overlay: bool,
    pub show_plugin_check_banner: bool,
    #[serde(default = "default_true")]
    pub show_danmaku: bool,
    #[serde(default = "default_true")]
    pub hud_expanded: bool,
    #[serde(default)]
    pub hud_locked: bool,
    #[serde(default)]
    pub chat_hotkey: ChatHotkey,
    #[serde(default = "default_afk_seconds")]
    pub afk_seconds: u32,
    pub quick_macros: Vec<QuickMacro>,
    pub radial_slices: Vec<WheelSlice>,
}

impl Default for RaidPrefs {
    fn default() -> Self {
        Self {
            mute: false,
            volume: DEFAULT_VOLUME,
            hud_scale: DEFAULT_HUD_SCALE,
            danmaku_scale: DEFAULT_DANMAKU_SCALE,
            danmaku_opacity: DEFAULT_DANMAKU_OPACITY,
            annotation_opacity: DEFAULT_ANNOTATION_OPACITY,
            ping_trigger: PingTrigger::AltMiddle,
            laptop_trigger: PingTrigger::CtrlAltRight,
            toast_on_ping: true,
            show_pins_overlay: true,
            show_plugin_check_banner: true,
            show_danmaku: true,
            hud_expanded: true,
            hud_locked: false,
            chat_hotkey: ChatHotkey::ShiftEnter,
            afk_seconds: DEFAULT_AFK_SECONDS,
            quick_macros: default_quick_macros(),
            radial_slices: default_radial_slices(),
        }
    }
}

fn default_quick_macros() -> Vec<QuickMacro> {
    vec![
        QuickMacro::Localized {
            zh: "看这里".into(),
            en: "Look here".into(),
        },
        QuickMacro::Localized {
            zh: "可导出".into(),
            en: "Ready to export".into(),
        },
        QuickMacro::Localized {
            zh: "稍等一下".into(),
            en: "Hold on a sec".into(),
        },
        QuickMacro::Localized {
            zh: "已修好".into(),
            en: "Fixed this".into(),
        },
        QuickMacro::Localized {
            zh: "帮我看下".into(),
            en: "Need a second pair of eyes".into(),
        },
    ]
}

fn default_radial_slices() -> Vec<WheelSlice> {
    vec![
        WheelSlice {
            id: "check".into(),
            label_zh: "看这里".into(),
            label_en: "Look".into(),
            color: [246, 196, 69],
        },
        WheelSlice {
            id: "fix".into(),
            label_zh: "需要修".into(),
            label_en: "Fix".into(),
            color: [235, 92, 82],
        },
        WheelSlice {
            id: "ok".into(),
            label_zh: "已通过".into(),
            label_en: "OK".into(),
            color: [86, 194, 113],
        },
        WheelSlice {
            id: "caution".into(),
            label_zh: "别动这".into(),
            label_en: "Hold".into(),
            color: [240, 138, 62],
        },
        WheelSlice {
            id: "sync".into(),
            label_zh: "来集合".into(),
            label_en: "Rally".into(),
            color: [86, 166, 245],
        },
    ]
}

impl RaidPrefs {
    fn normalize(&mut self) {
        self.volume = clamp_or(self.volume, DEFAULT_VOLUME, 0.0, 1.0);
        self.hud_scale = clamp_or(self.hud_scale, DEFAULT_HUD_SCALE, 0.85, 2.0);
        self.danmaku_scale = clamp_or(self.danmaku_scale, DEFAULT_DANMAKU_SCALE, 0.85, 2.2);
        self.danmaku_opacity = clamp_or(self.danmaku_opacity, DEFAULT_DANMAKU_OPACITY, 0.25, 1.0);
        self.annotation_opacity = clamp_or(
            self.annotation_opacity,
            DEFAULT_ANNOTATION_OPACITY,
            0.20,
            1.0,
        );
        self.afk_seconds = self.afk_seconds.clamp(MIN_AFK_SECONDS, MAX_AFK_SECONDS);
        if self.radial_slices.is_empty() {
            self.radial_slices = default_radial_slices();
        }
        self.radial_slices.truncate(MAX_RADIAL_SLICES);
        for (idx, slice) in self.radial_slices.iter_mut().enumerate() {
            slice.id = slice.id.trim().to_owned();
            if slice.id.is_empty() {
                slice.id = format!("slice_{}", idx + 1);
            }
            slice.label_zh = slice.label_zh.trim().to_owned();
            slice.label_en = slice.label_en.trim().to_owned();
            if slice.label_zh.is_empty() {
                slice.label_zh = if !slice.label_en.is_empty() {
                    slice.label_en.clone()
                } else {
                    slice.id.clone()
                };
            }
            if slice.label_en.is_empty() {
                slice.label_en = slice.label_zh.clone();
            }
        }
    }

    /// Parse a `raid-prefs.json` string, tolerating a leading UTF-8 BOM and missing fields.
    pub fn parse_json(text: &str) -> Result<Self, serde_json::Error> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut prefs: Self = serde_json::from_str(text)?;
        prefs.normalize();
        Ok(prefs)
    }
}

type FileStamp = (Option<SystemTime>, u64);

struct PrefsStore {
    path: PathBuf,
    prefs: Arc<RaidPrefs>,
    stamp: Option<FileStamp>,
    bad_stamp: Option<FileStamp>,
    looked: Option<Instant>,
}

impl PrefsStore {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            prefs: Arc::clone(&DEFAULT_PREFS),
            stamp: None,
            bad_stamp: None,
            looked: None,
        }
    }

    fn snapshot(&mut self) -> Arc<RaidPrefs> {
        if self.looked.is_none_or(|at| at.elapsed() >= RELOAD_INTERVAL) {
            self.refresh();
        }
        Arc::clone(&self.prefs)
    }

    fn refresh(&mut self) {
        self.looked = Some(Instant::now());
        let Ok(meta) = fs::metadata(&self.path) else {
            if self.stamp.is_some() || !self.is_default() {
                self.prefs = Arc::clone(&DEFAULT_PREFS);
                self.stamp = None;
                self.bad_stamp = None;
            }
            return;
        };
        let stamp = (meta.modified().ok(), meta.len());
        if self.stamp == Some(stamp) || self.bad_stamp == Some(stamp) {
            return;
        }
        let Ok(text) = fs::read_to_string(&self.path) else {
            self.bad_stamp = Some(stamp);
            return;
        };
        match RaidPrefs::parse_json(&text) {
            Ok(prefs) => {
                self.prefs = Arc::new(prefs);
                self.stamp = Some(stamp);
                self.bad_stamp = None;
            }
            Err(_) => {
                self.bad_stamp = Some(stamp);
            }
        }
    }

    fn save(&mut self, prefs: &RaidPrefs) -> io::Result<()> {
        let mut normalized = prefs.clone();
        normalized.normalize();
        let bytes = serde_json::to_vec_pretty(&normalized)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension(format!("tmp-{}", Uuid::new_v4()));
        let write_result = (|| -> io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            if let Err(err) = fs::rename(&tmp, &self.path) {
                if self.path.exists() {
                    let _ = fs::remove_file(&self.path);
                    fs::rename(&tmp, &self.path)?;
                } else {
                    return Err(err);
                }
            }
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }

        let stamp = fs::metadata(&self.path)
            .ok()
            .map(|m| (m.modified().ok(), m.len()));
        self.prefs = Arc::new(normalized);
        self.stamp = stamp;
        self.bad_stamp = None;
        self.looked = Some(Instant::now());
        Ok(())
    }

    fn is_default(&self) -> bool {
        *self.prefs == **DEFAULT_PREFS
    }
}

/// Enable machine-local raid prefs from [`RAID_PREFS_ENV`] (when non-empty) or `default_path`.
pub fn use_raid_prefs(default_path: &Path) {
    let path = std::env::var_os(RAID_PREFS_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_path.to_owned());
    let mut store = PrefsStore::new(path);
    store.refresh();
    *RAID_PREFS.write().unwrap_or_else(|e| e.into_inner()) = Some(store);
}

/// Return the current raid prefs snapshot, hot-reloading at most once every 2 seconds.
pub fn current_raid_prefs() -> Arc<RaidPrefs> {
    {
        let guard = RAID_PREFS.read().unwrap_or_else(|e| e.into_inner());
        let Some(store) = guard.as_ref() else {
            return Arc::clone(&DEFAULT_PREFS);
        };
        if store
            .looked
            .is_some_and(|at| at.elapsed() < RELOAD_INTERVAL)
        {
            return Arc::clone(&store.prefs);
        }
    }
    let mut guard = RAID_PREFS.write().unwrap_or_else(|e| e.into_inner());
    match guard.as_mut() {
        Some(store) => store.snapshot(),
        None => Arc::clone(&DEFAULT_PREFS),
    }
}

/// Atomically write `prefs` to the configured path and immediately refresh the in-memory cache.
pub fn save_raid_prefs(prefs: &RaidPrefs) -> io::Result<()> {
    let mut guard = RAID_PREFS.write().unwrap_or_else(|e| e.into_inner());
    let Some(store) = guard.as_mut() else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "raid prefs path is not configured",
        ));
    };
    store.save(prefs)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("bae-raid-prefs-{}", Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parse_bom_partial_defaults_and_volume_clamp() {
        let json = "\u{feff}{\"mute\": true, \"volume\": 2.5, \"ping_trigger\": \"Alt+Shift+Right\", \"status_presets\": [{\"id\": \"legacy\"}]}";
        let prefs = RaidPrefs::parse_json(json).unwrap();
        assert!(prefs.mute);
        assert_eq!(prefs.volume, 1.0);
        assert_eq!(prefs.ping_trigger, PingTrigger::AltShiftRight);
        assert_eq!(prefs.laptop_trigger, PingTrigger::CtrlAltRight);
        assert!(prefs.toast_on_ping);
        assert!(!prefs.radial_slices.is_empty());
    }

    #[test]
    fn store_hot_reload_broken_json_recovery_save_and_delete_reset() {
        let dir = TempDir::new();
        let path = dir.path().join("raid-prefs.json");
        let mut store = PrefsStore::new(path.clone());

        // Missing file uses defaults.
        store.refresh();
        assert_eq!(*store.prefs, RaidPrefs::default());

        // Valid BOM file loads.
        fs::write(&path, "\u{feff}{\"mute\":true,\"volume\":0.25}").unwrap();
        store.refresh();
        assert!(store.prefs.mute);
        assert_eq!(store.prefs.volume, 0.25);

        // Broken JSON keeps last valid config.
        std::thread::sleep(Duration::from_millis(50));
        fs::write(&path, "{broken json").unwrap();
        store.refresh();
        assert!(store.prefs.mute);
        assert_eq!(store.prefs.volume, 0.25);

        // Valid update replaces config.
        std::thread::sleep(Duration::from_millis(50));
        fs::write(&path, r#"{"mute":false,"toast_on_ping":false}"#).unwrap();
        store.refresh();
        assert!(!store.prefs.mute);
        assert!(!store.prefs.toast_on_ping);

        // Atomic save updates disk and cache immediately.
        let mut edited = (*store.prefs).clone();
        edited.volume = 0.4;
        edited.ping_trigger = PingTrigger::CtrlAltRight;
        store.save(&edited).unwrap();
        assert_eq!(store.prefs.volume, 0.4);
        assert_eq!(store.prefs.ping_trigger, PingTrigger::CtrlAltRight);
        let disk = RaidPrefs::parse_json(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(disk.volume, 0.4);
        assert_eq!(disk.ping_trigger, PingTrigger::CtrlAltRight);

        // Deleting file resets to defaults.
        fs::remove_file(&path).unwrap();
        store.refresh();
        assert_eq!(*store.prefs, RaidPrefs::default());
    }

    #[test]
    fn global_use_save_and_current_prefs() {
        let dir = TempDir::new();
        let path = dir.path().join("global-raid-prefs.json");
        use_raid_prefs(&path);
        let custom = RaidPrefs {
            mute: true,
            volume: 0.3,
            ..RaidPrefs::default()
        };
        save_raid_prefs(&custom).unwrap();
        let current = current_raid_prefs();
        assert!(current.mute);
        assert_eq!(current.volume, 0.3);
    }

    #[test]
    fn quick_macros_localized_plain_and_v2_defaults() {
        let defaults = RaidPrefs::default();
        assert!(defaults.show_danmaku);
        assert!(defaults.hud_expanded);
        assert!(!defaults.hud_locked);
        assert_eq!(defaults.chat_hotkey, ChatHotkey::ShiftEnter);
        assert_eq!(defaults.quick_macros.len(), 5);
        assert_eq!(defaults.quick_macros[0].text(true), "看这里");
        assert_eq!(defaults.quick_macros[0].text(false), "Look here");

        let json = r#"{
            "show_danmaku": false,
            "chat_hotkey": "CtrlEnter",
            "quick_macros": [
                { "zh": "你好", "en": "Hello" },
                "Legacy macro",
                { "zh": "", "en": "EN only" }
            ]
        }"#;
        let parsed = RaidPrefs::parse_json(json).unwrap();
        assert!(!parsed.show_danmaku);
        assert!(parsed.hud_expanded);
        assert_eq!(parsed.chat_hotkey, ChatHotkey::CtrlEnter);
        assert_eq!(parsed.quick_macros.len(), 3);
        assert_eq!(parsed.quick_macros[0].text(true), "你好");
        assert_eq!(parsed.quick_macros[0].text(false), "Hello");
        assert_eq!(parsed.quick_macros[1].text(true), "Legacy macro");
        assert_eq!(parsed.quick_macros[1].text(false), "Legacy macro");
        assert_eq!(parsed.quick_macros[2].text(true), "EN only");

        let disabled = RaidPrefs::parse_json(r#"{"chat_hotkey":"Disabled"}"#).unwrap();
        assert_eq!(disabled.chat_hotkey, ChatHotkey::Disabled);
    }

    #[test]
    fn hud_scale_and_danmaku_defaults_clamp_and_legacy_json() {
        let defaults = RaidPrefs::default();
        assert_eq!(defaults.hud_scale, 1.25);
        assert_eq!(defaults.danmaku_scale, 1.25);
        assert_eq!(defaults.danmaku_opacity, 0.90);
        assert_eq!(defaults.annotation_opacity, 1.0);
        assert!(!defaults.hud_locked);

        // Legacy JSON missing new fields falls back to defaults.
        let legacy = RaidPrefs::parse_json(r#"{"mute": false}"#).unwrap();
        assert_eq!(legacy.hud_scale, 1.25);
        assert_eq!(legacy.danmaku_scale, 1.25);
        assert_eq!(legacy.danmaku_opacity, 0.90);
        assert_eq!(legacy.annotation_opacity, 1.0);
        assert!(!legacy.hud_locked);

        let locked = RaidPrefs::parse_json(r#"{"hud_locked": true}"#).unwrap();
        assert!(locked.hud_locked);

        // Out-of-range values clamp safely.
        let clamped_low = RaidPrefs::parse_json(
            r#"{"hud_scale": 0.1, "danmaku_scale": 0.2, "danmaku_opacity": -1.0, "annotation_opacity": 0.05}"#,
        )
        .unwrap();
        assert_eq!(clamped_low.hud_scale, 0.85);
        assert_eq!(clamped_low.danmaku_scale, 0.85);
        assert_eq!(clamped_low.danmaku_opacity, 0.25);
        assert_eq!(clamped_low.annotation_opacity, 0.20);

        let clamped_high = RaidPrefs::parse_json(
            r#"{"hud_scale": 5.0, "danmaku_scale": 9.0, "danmaku_opacity": 2.0, "annotation_opacity": 3.0}"#,
        )
        .unwrap();
        assert_eq!(clamped_high.hud_scale, 2.0);
        assert_eq!(clamped_high.danmaku_scale, 2.2);
        assert_eq!(clamped_high.danmaku_opacity, 1.0);
        assert_eq!(clamped_high.annotation_opacity, 1.0);
    }

    #[test]
    fn afk_seconds_default_and_clamp_bounds() {
        assert_eq!(RaidPrefs::default().afk_seconds, 10);
        let legacy = RaidPrefs::parse_json(r#"{"mute": false}"#).unwrap();
        assert_eq!(legacy.afk_seconds, 10);

        let low = RaidPrefs::parse_json(r#"{"afk_seconds": 0}"#).unwrap();
        assert_eq!(low.afk_seconds, 3);
        let custom = RaidPrefs::parse_json(r#"{"afk_seconds": 45}"#).unwrap();
        assert_eq!(custom.afk_seconds, 45);
        let high = RaidPrefs::parse_json(r#"{"afk_seconds": 99999}"#).unwrap();
        assert_eq!(high.afk_seconds, 3600);
    }

    #[test]
    fn radial_slices_truncate_to_max_restore_defaults_and_fill_blanks() {
        let empty = RaidPrefs::parse_json(r#"{"radial_slices": []}"#).unwrap();
        assert_eq!(empty.radial_slices, default_radial_slices());

        let many: Vec<WheelSlice> = (0..11)
            .map(|i| WheelSlice {
                id: if i == 0 {
                    "   ".into()
                } else {
                    format!(" s{i} ")
                },
                label_zh: if i == 1 { "".into() } else { format!("标{i}") },
                label_en: if i == 2 { "  ".into() } else { format!("L{i}") },
                color: [10, 20, 30],
            })
            .collect();
        let json = serde_json::json!({ "radial_slices": many }).to_string();
        let parsed = RaidPrefs::parse_json(&json).unwrap();
        assert_eq!(parsed.radial_slices.len(), MAX_RADIAL_SLICES);
        assert_eq!(parsed.radial_slices[0].id, "slice_1");
        assert_eq!(parsed.radial_slices[1].id, "s1");
        assert_eq!(parsed.radial_slices[1].label_zh, "L1");
        assert_eq!(parsed.radial_slices[2].label_en, "标2");
        assert_eq!(parsed.radial_slices[7].id, "s7");

        let dir = TempDir::new();
        let path = dir.path().join("slices-prefs.json");
        let mut store = PrefsStore::new(path.clone());
        let raw = RaidPrefs {
            radial_slices: many,
            ..RaidPrefs::default()
        };
        store.save(&raw).unwrap();
        assert_eq!(store.prefs.radial_slices.len(), MAX_RADIAL_SLICES);
        let disk = RaidPrefs::parse_json(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(disk.radial_slices.len(), MAX_RADIAL_SLICES);
    }
}
