//! Shared formatting, status, stage, comp-matching, palette, and IME helpers for `bae-raid-ui`.

use bae_model::{PrimPath, PrimType, Stage};
use bae_raid::{
    Anchor, EXTRA_PIN_NUMBER, RECORD_PIN, RECORD_QUEST, RECORD_REGION, RaidConnectionState,
    RaidRecord, RaidState, RecordState, StatusSlot,
};
use bae_ui::theme::color;
use bae_ui::tr;
use egui::{Color32, Key, Modifiers};

use crate::i18n::status_tag_label;

pub(crate) const PIN_COLOR: Color32 = Color32::from_rgb(245, 194, 72);
pub(crate) const REGION_COLOR: Color32 = Color32::from_rgb(86, 198, 224);
pub(crate) const LIVE_DOT_COLOR: Color32 = Color32::from_rgb(68, 208, 132);
pub(crate) const SLATE_ACCENT: Color32 = Color32::from_rgb(106, 158, 232);
pub(crate) const AMBER_ACCENT: Color32 = Color32::from_rgb(240, 158, 68);
pub(crate) const DANGER_ACCENT: Color32 = Color32::from_rgb(235, 92, 82);
pub(crate) const VIOLET_ACCENT: Color32 = Color32::from_rgb(168, 132, 234);

/// Duration for temporary viewport highlight pulse when clicking a completed annotation.
pub(crate) const SPOTLIGHT_MS: i64 = 3_000;

/// Resolve a collaborator status slot into its accent color and localized display label.
pub(crate) fn status_display(status: Option<&StatusSlot>) -> (Color32, String) {
    let Some(st) = status else {
        return (LIVE_DOT_COLOR, status_tag_label("auto_adjusting"));
    };
    let accent = if !st.auto && st.tag == "need_help" {
        DANGER_ACCENT
    } else if !st.auto && st.caution {
        AMBER_ACCENT
    } else {
        match st.tag.as_str() {
            "auto_afk" => Color32::from_gray(145),
            "auto_rendering" | "rendering" => PIN_COLOR,
            "auto_playing" => LIVE_DOT_COLOR,
            _ => SLATE_ACCENT,
        }
    };
    (accent, status_tag_label(&st.tag))
}

/// Resolve a room connection state into its status dot color and localized badge label.
pub(crate) fn connection_display(conn: RaidConnectionState) -> (Color32, &'static str) {
    match conn {
        RaidConnectionState::Solo => (Color32::from_gray(132), ""),
        RaidConnectionState::Connecting => (AMBER_ACCENT, tr("Connecting...")),
        RaidConnectionState::Connected => (LIVE_DOT_COLOR, ""),
        RaidConnectionState::Reconnecting => (AMBER_ACCENT, tr("Reconnecting...")),
        RaidConnectionState::Offline => (Color32::from_gray(132), tr("Disconnected")),
    }
}

/// Whether a manual caution hold applies to `(comp, comp_ae_id)`.
pub(crate) fn is_comp_caution_active(
    status: Option<&StatusSlot>,
    comp: Option<&PrimPath>,
    comp_ae_id: Option<i32>,
) -> bool {
    let Some(st) = status else {
        return false;
    };
    if st.auto || !st.caution {
        return false;
    }
    let Some(comp) = comp else {
        return true;
    };
    let matches_ae =
        comp_ae_id.is_some() && st.busy_comp_ae_id.is_some() && comp_ae_id == st.busy_comp_ae_id;
    let matches_path = st
        .busy_comp_path
        .as_deref()
        .is_some_and(|p| p == comp.as_str());
    let unscoped = st.busy_comp_ae_id.is_none() && st.busy_comp_path.is_none();
    matches_ae || matches_path || unscoped
}

/// Whether `state` is still open for resolution in the live viewport.
pub(crate) fn is_unresolved_state(state: RecordState) -> bool {
    !matches!(state, RecordState::Resolved | RecordState::Archived)
}

/// Localized label for a record workflow state.
pub(crate) fn record_state_label(state: RecordState) -> &'static str {
    match state {
        RecordState::Open => tr("Unresolved"),
        RecordState::InProgress => tr("In progress"),
        RecordState::Review => tr("In review"),
        RecordState::Resolved => tr("Completed"),
        RecordState::Archived => tr("Archived"),
    }
}

/// Formatted badge label (`Pin #1`, `Lasso #2`, or `Quest`) for an annotation record.
pub(crate) fn record_badge_label(rec: &RaidRecord) -> String {
    let num = rec
        .extra
        .get(EXTRA_PIN_NUMBER)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    match rec.kind.as_str() {
        RECORD_PIN => tr("Pin #{n}").replace("{n}", &num.to_string()),
        RECORD_REGION => {
            if rec.region_points().is_some() {
                tr("Lasso #{n}").replace("{n}", &num.to_string())
            } else {
                tr("Region #{n}").replace("{n}", &num.to_string())
            }
        }
        RECORD_QUEST => tr("Quest").to_owned(),
        _ => "!".to_owned(),
    }
}

/// Count unresolved pin and freehand region annotations in `(comp, comp_ae_id, round)`.
pub(crate) fn comp_unresolved_count(
    state: &RaidState,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    round: u32,
) -> usize {
    state
        .records
        .iter()
        .filter(|r| {
            (r.kind == RECORD_PIN || r.kind == RECORD_REGION)
                && r.record_round() == round
                && is_unresolved_state(r.state)
                && r.anchor
                    .as_ref()
                    .is_some_and(|a| anchor_matches_comp(a, comp, comp_ae_id))
        })
        .count()
}

/// Accent color for a pin or region annotation in `state`.
pub(crate) fn state_accent_color(state: RecordState, is_region: bool) -> Color32 {
    match state {
        RecordState::Open => {
            if is_region {
                REGION_COLOR
            } else {
                PIN_COLOR
            }
        }
        RecordState::InProgress => SLATE_ACCENT,
        RecordState::Review => VIOLET_ACCENT,
        RecordState::Resolved => LIVE_DOT_COLOR,
        RecordState::Archived => Color32::from_gray(150),
    }
}

/// Format a non-negative relative age label, clamping future timestamps safely.
pub(crate) fn format_age(now_ms: i64, ts_ms: i64) -> String {
    let secs = now_ms.saturating_sub(ts_ms).max(0) / 1000;
    if secs < 5 {
        tr("just now").to_owned()
    } else if secs < 60 {
        tr("{n}s ago").replace("{n}", &secs.to_string())
    } else if secs < 3600 {
        tr("{n}m ago").replace("{n}", &(secs / 60).to_string())
    } else {
        tr("{n}h ago").replace("{n}", &(secs / 3600).to_string())
    }
}

/// Match an anchor against `(comp, comp_ae_id)` preferring numeric AE id when present.
pub(crate) fn anchor_matches_comp(
    anchor: &Anchor,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
) -> bool {
    bae_raid::state::comp_matches(anchor.comp_ae_id, &anchor.comp_path, comp_ae_id, comp)
}

/// Truncate `text` to at most `max_chars` Unicode scalar values, appending an ellipsis if cut.
pub(crate) fn trim_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

/// Return a collaborator display name, replacing empty or legacy `"user"` placeholders
/// with the active local display name (or `"Me"` when still empty).
pub(crate) fn display_author(raw: &str, local_name: &str) -> String {
    let r = raw.trim();
    if !r.is_empty() && r != "user" {
        return r.to_owned();
    }
    let l = local_name.trim();
    if !l.is_empty() && l != "user" {
        return l.to_owned();
    }
    tr("Me").to_owned()
}

/// Return whether a record's stored `author` belongs to the local collaborator.
///
/// Matches empty or legacy `"user"` placeholders (consistent with [`display_author`]),
/// exact `local_client_id`, and case-insensitive `local_name` (consistent with
/// mention matching in `bae-raid`).
pub(crate) fn is_local_record_author(
    author: &str,
    local_client_id: &str,
    local_name: &str,
) -> bool {
    let raw = author.trim();
    if raw.is_empty() || raw == "user" {
        return true;
    }
    let cid = local_client_id.trim();
    if !cid.is_empty() && raw == cid {
        return true;
    }
    let name = local_name.trim();
    !name.is_empty() && raw.to_lowercase() == name.to_lowercase()
}

/// Return the first composition path in `stage`, if any.
pub(crate) fn first_comp_path(stage: &Stage) -> Option<PrimPath> {
    stage.prims_of(&PrimType::COMP).first().cloned()
}

/// Choose crisp dark or white text ink for legibility against `c`.
pub(crate) fn ink_on(c: Color32) -> Color32 {
    let luma = 0.299 * f32::from(c.r()) + 0.587 * f32::from(c.g()) + 0.114 * f32::from(c.b());
    if luma > 150.0 {
        color::PANEL_DARK_TEXT
    } else {
        Color32::WHITE
    }
}

/// Return `true` only when `input_resp` submitted via `Enter` without active IME composition,
/// consuming the `Enter` key event so it cannot leak into viewer shortcuts.
pub(crate) fn ime_active_or_consume_enter(
    ui: &egui::Ui,
    input_resp: &egui::Response,
    skip: bool,
) -> bool {
    if skip {
        return false;
    }
    let has_ime = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))));
    if has_ime {
        return false;
    }
    input_resp.lost_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
}

/// Render platform-appropriate shortcut wording (`Cmd`/`Opt` on macOS, `Ctrl`/`Alt` elsewhere).
pub(crate) fn platform_hotkey_label(chord: &str) -> String {
    if cfg!(target_os = "macos") {
        chord.replace("Ctrl", "Cmd").replace("Alt", "Opt")
    } else {
        chord.to_owned()
    }
}
