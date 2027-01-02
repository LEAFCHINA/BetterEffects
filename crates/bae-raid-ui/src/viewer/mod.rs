//! Viewer overlay orchestrator: solo/Zen-mode gating, centralized repaint scheduling,
//! Escape priority handling, hit-testing, and modular overlay painting.

mod annotations;
mod banners;
mod capsule;
mod chat_bar;
mod danmaku;
mod live_room;
mod reminders;
mod style;
mod support;

#[cfg(test)]
mod tests;

use std::time::Duration;

use bae_model::PrimPath;
use bae_raid::{ChatHotkey, PingTrigger, RECORD_PIN, RECORD_REGION};
use bae_ui::{PanelContext, tr};
use egui::{Key, Modifiers, PointerButton, Pos2, Rect};

use crate::common::{anchor_matches_comp, is_unresolved_state};
use crate::resource::{RaidUi, ViewMapping, now_ms};

const ARCHIVED_HINT_MS: i64 = 2_800;

/// Centralized repaint intent returned by viewer sub-modules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RepaintNeed {
    #[default]
    None,
    After(Duration),
    Immediate,
}

impl RepaintNeed {
    pub(super) fn merge(&mut self, other: Self) {
        *self = match (*self, other) {
            (Self::Immediate, _) | (_, Self::Immediate) => Self::Immediate,
            (Self::After(a), Self::After(b)) => Self::After(a.min(b)),
            (Self::After(d), Self::None) | (Self::None, Self::After(d)) => Self::After(d),
            (Self::None, Self::None) => Self::None,
        };
    }

    pub(super) fn schedule(self, ctx: &egui::Context) {
        match self {
            Self::None => {}
            Self::After(d) => ctx.request_repaint_after(d.max(Duration::from_millis(1))),
            Self::Immediate => ctx.request_repaint(),
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct ViewerOverlayHitRects {
    pub locked: bool,
    pub lock_btn: Option<Rect>,
    pub live_room: Option<Rect>,
    pub banner: Option<Rect>,
    pub priority_banner: Option<Rect>,
    pub archived_pill: Option<Rect>,
    pub popup: Option<Rect>,
    pub pins: Vec<Rect>,
    pub danmaku_anchors: Vec<Rect>,
    pub support_cards: Vec<Rect>,
    pub hud_bar: Option<Rect>,
    pub hud_menu: Option<Rect>,
    pub hud_status_menu: Option<Rect>,
    pub hud_round_menu: Option<Rect>,
    pub hud_settings_menu: Option<Rect>,
    pub chat_bar: Option<Rect>,
    pub chat_macros: Option<Rect>,
    pub reminders_btn: Option<Rect>,
    pub reminders_popover: Option<Rect>,
    pub missing_plugins_btn: Option<Rect>,
    pub missing_plugins_popover: Option<Rect>,
    #[cfg(test)]
    pub reminder_del_rects: Vec<(String, Rect)>,
    #[cfg(test)]
    pub hud_collapse_btn: Option<Rect>,
    #[cfg(test)]
    pub hud_hide_btn: Option<Rect>,
    #[cfg(test)]
    pub chat_close_btn: Option<Rect>,
    #[cfg(test)]
    pub room_toggle_btn: Option<Rect>,
    #[cfg(test)]
    pub live_room_header: Option<Rect>,
    #[cfg(test)]
    pub status_badge_rect: Option<Rect>,
    #[cfg(test)]
    pub return_btn_rect: Option<Rect>,
    #[cfg(test)]
    pub room_chip_rows: Vec<Vec<Rect>>,
    #[cfg(test)]
    pub support_ribbon_rect: Option<Rect>,
    #[cfg(test)]
    pub support_action_bar_rect: Option<Rect>,
    #[cfg(test)]
    pub red_glow_active: bool,
    #[cfg(test)]
    pub orange_glow_active: bool,
}

impl ViewerOverlayHitRects {
    pub(super) fn contains(&self, pos: Pos2) -> bool {
        if self.locked {
            return self.lock_btn.is_some_and(|r| r.contains(pos));
        }
        self.banner.is_some_and(|r| r.contains(pos))
            || self.live_room.is_some_and(|r| r.contains(pos))
            || self.popup.is_some_and(|r| r.contains(pos))
            || self.pins.iter().any(|r| r.contains(pos))
            || self.danmaku_anchors.iter().any(|r| r.contains(pos))
            || self.support_cards.iter().any(|r| r.contains(pos))
            || self.hud_bar.is_some_and(|r| r.contains(pos))
            || self.hud_menu.is_some_and(|r| r.contains(pos))
            || self.chat_bar.is_some_and(|r| r.contains(pos))
            || self.chat_macros.is_some_and(|r| r.contains(pos))
            || self.reminders_btn.is_some_and(|r| r.contains(pos))
            || self.reminders_popover.is_some_and(|r| r.contains(pos))
            || self.missing_plugins_btn.is_some_and(|r| r.contains(pos))
            || self
                .missing_plugins_popover
                .is_some_and(|r| r.contains(pos))
    }
}

pub(super) fn rects_close(a: Rect, b: Rect) -> bool {
    (a.min - b.min).length() <= 0.5 && (a.max - b.max).length() <= 0.5
}

#[derive(Clone)]
pub(super) struct ArchivedHint {
    pub text: String,
    pub until_ms: i64,
}

pub(super) fn viewer_overlay_id(panel: &str) -> egui::Id {
    egui::Id::new(("bae_raid_viewer_overlay", panel))
}

pub(super) fn archived_hint_id(panel: &str) -> egui::Id {
    egui::Id::new(("bae_raid_archived_hint", panel))
}

fn axes_inset_id(panel: &str) -> egui::Id {
    egui::Id::new(("bae_raid_viewer_axes_inset", panel))
}

/// Record whether the viewer's lower-left 3D Reference Axes are currently shown
/// so the bottom-left quick-chat pill shifts cleanly out of their way.
pub fn set_viewer_axes_inset(ui: &egui::Ui, panel: &str, axes_shown: bool) {
    ui.ctx()
        .data_mut(|d| d.insert_temp(axes_inset_id(panel), axes_shown));
}

/// Single source-of-truth viewer overlay mode derived from collab state,
/// Zen-mode toggle, and whether the active composition has open persistent pins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewerHudMode {
    /// Solo mode with no open pins: render nothing, zero capture, zero FPS offset.
    Off,
    /// Solo mode with open persistent pins/regions: render pins and pin popup only.
    PinsOnly,
    /// Collab mode with Zen mode (`hud_hidden`): render only the tiny top-right restore pill.
    Zen,
    /// Collab mode with full viewer HUD chrome.
    Full,
}

impl ViewerHudMode {
    /// Compute the effective overlay mode from collaboration, Zen, and pin state.
    pub const fn compute(collab_active: bool, hud_hidden: bool, has_open_pins: bool) -> Self {
        if collab_active {
            if hud_hidden { Self::Zen } else { Self::Full }
        } else if has_open_pins {
            Self::PinsOnly
        } else {
            Self::Off
        }
    }

    /// Whether streaming chrome (Live Room, capsule, chat pill, like pill, danmaku) is visible.
    pub const fn shows_streaming_chrome(self) -> bool {
        matches!(self, Self::Full)
    }

    /// Whether persistent spatial pins/regions may render in this mode.
    pub const fn shows_pins(self) -> bool {
        matches!(self, Self::PinsOnly | Self::Full)
    }

    /// Whether the viewer's top-right FPS readout must shift below Raid top-right chrome.
    pub const fn offsets_top_right_fps(self) -> bool {
        matches!(self, Self::Zen | Self::Full)
    }

    /// Whether live chat/ping/pin-create shortcuts are active in this mode.
    pub const fn allows_triggers(self) -> bool {
        matches!(self, Self::Full)
    }
}

/// Compute the effective [`ViewerHudMode`] from `resources` and active-comp pin presence.
pub fn viewer_hud_mode(resources: &bae_app::Resources, has_open_pins: bool) -> ViewerHudMode {
    let Some(raid) = resources.get::<RaidUi>() else {
        return ViewerHudMode::Off;
    };
    let collab_active = raid.effective_collab_active();
    let hud_hidden = raid.read_draft(|d| d.hud_hidden);
    ViewerHudMode::compute(collab_active, hud_hidden, has_open_pins)
}

/// Returns `true` when Raid top-right chrome (full HUD or Zen restore pill) occupies
/// the viewer's top-right corner so the FPS readout must be offset downward.
pub fn is_hud_visible(resources: &bae_app::Resources) -> bool {
    viewer_hud_mode(resources, false).offsets_top_right_fps()
}

/// Returns `true` when any dismissible raid overlay allowed by the active [`ViewerHudMode`]
/// is currently open.
pub fn wants_escape(resources: &bae_app::Resources) -> bool {
    let Some(raid) = resources.get::<RaidUi>() else {
        return false;
    };
    let collab_active = raid.effective_collab_active();
    raid.read_draft(|d| {
        let mode = ViewerHudMode::compute(collab_active, d.hud_hidden, d.pin_popup.is_some());
        d.has_dismissible_for(mode)
    })
}

/// Consume `Key::Escape` for the topmost open raid overlay before viewer tools act on it.
///
/// Prevents same-frame double-Escape where closing a HUD popup would also cancel Pen/Free Transform.
pub fn handle_escape(ui: &egui::Ui, resources: &bae_app::Resources) -> bool {
    let Some(raid) = resources.get::<RaidUi>() else {
        return false;
    };
    let collab_active = raid.effective_collab_active();
    let mode = raid.read_draft(|d| {
        let m = ViewerHudMode::compute(collab_active, d.hud_hidden, d.pin_popup.is_some());
        d.has_dismissible_for(m).then_some(m)
    });
    let Some(mode) = mode else {
        return false;
    };
    if !ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        return false;
    }
    raid.mutate_draft(|d| match mode {
        ViewerHudMode::Off | ViewerHudMode::Zen => {}
        ViewerHudMode::PinsOnly => {
            d.pin_popup = None;
        }
        ViewerHudMode::Full => {
            if d.ping_wheel.take().is_some() {
                return;
            }
            if d.region_drag.take().is_some() {
                return;
            }
            if d.pin_popup.take().is_some() {
                return;
            }
            if d.hud_status_menu_open
                || d.hud_round_menu_open
                || d.hud_settings_menu_open
                || d.hud_reminders_open
                || d.hud_missing_plugins_open
            {
                d.hud_status_menu_open = false;
                d.hud_support_open = false;
                d.hud_round_menu_open = false;
                d.hud_settings_menu_open = false;
                d.hud_reminders_open = false;
                d.hud_missing_plugins_open = false;
                d.settings_slices_draft = None;
                return;
            }
            d.hud_chat_open = false;
            d.hud_chat_focus = false;
            d.hud_macros_open = false;
        }
    });
    true
}

/// Returns `true` when the radial ping wheel or a freehand lasso drag is active, or
/// a wheel/pin trigger chord (`Shift+Alt+Middle`) is held while collab HUD is active and unlocked.
pub fn is_ping_wheel_active(ui: &egui::Ui, resources: &bae_app::Resources) -> bool {
    let Some(raid) = resources.get::<RaidUi>() else {
        return false;
    };
    let prefs = bae_raid::current_raid_prefs();
    if prefs.hud_locked || !viewer_hud_mode(resources, false).allows_triggers() {
        return false;
    }
    if raid.read_draft(|d| d.ping_wheel.is_some() || d.region_drag.is_some()) {
        return true;
    }
    ui.input(|i| {
        trigger_held(i, prefs.ping_trigger)
            || trigger_held(i, prefs.laptop_trigger)
            || (i.modifiers.shift
                && i.modifiers.alt
                && !i.modifiers.ctrl
                && !i.modifiers.command
                && (i.pointer.button_down(PointerButton::Middle)
                    || i.pointer.button_pressed(PointerButton::Middle)))
    })
}

/// Returns `true` when the ping wheel/lasso drag is active or the pointer lies over
/// an interactive raid overlay widget from the last pass. Unanchored danmaku are
/// excluded so they remain 100% click-through. When `hud_locked` is enabled,
/// only the top-right unlock padlock button captures the pointer.
pub fn is_viewer_overlay_capturing(
    ui: &egui::Ui,
    resources: &bae_app::Resources,
    panel: &str,
    area: Rect,
) -> bool {
    if resources.get::<RaidUi>().is_none() {
        return false;
    }
    let pos = ui.input(|i| {
        i.pointer
            .interact_pos()
            .or_else(|| i.pointer.hover_pos())
            .or_else(|| i.pointer.latest_pos())
    });
    let cached = ui
        .ctx()
        .data(|d| d.get_temp::<ViewerOverlayHitRects>(viewer_overlay_id(panel)));
    if let Some(rects) = &cached
        && rects.locked
    {
        let Some(pos) = pos.filter(|p| area.contains(*p)) else {
            return false;
        };
        return rects.contains(pos);
    }
    if is_ping_wheel_active(ui, resources) {
        return true;
    }
    let Some(pos) = pos.filter(|p| area.contains(*p)) else {
        return false;
    };
    let Some(rects) = cached else {
        return false;
    };
    rects.contains(pos)
}

pub(super) fn trigger_pressed(i: &egui::InputState, trigger: PingTrigger) -> bool {
    match trigger {
        PingTrigger::AltMiddle => {
            i.modifiers.alt
                && !i.modifiers.ctrl
                && !i.modifiers.command
                && !i.modifiers.shift
                && i.pointer.button_pressed(PointerButton::Middle)
        }
        PingTrigger::CtrlAltRight => {
            (i.modifiers.ctrl || i.modifiers.command)
                && i.modifiers.alt
                && !i.modifiers.shift
                && i.pointer.button_pressed(PointerButton::Secondary)
        }
        PingTrigger::AltShiftRight => {
            i.modifiers.alt
                && i.modifiers.shift
                && !i.modifiers.ctrl
                && !i.modifiers.command
                && i.pointer.button_pressed(PointerButton::Secondary)
        }
    }
}

fn trigger_held(i: &egui::InputState, trigger: PingTrigger) -> bool {
    match trigger {
        PingTrigger::AltMiddle => {
            i.modifiers.alt
                && !i.modifiers.ctrl
                && !i.modifiers.command
                && !i.modifiers.shift
                && i.pointer.button_down(PointerButton::Middle)
        }
        PingTrigger::CtrlAltRight => {
            (i.modifiers.ctrl || i.modifiers.command)
                && i.modifiers.alt
                && !i.modifiers.shift
                && i.pointer.button_down(PointerButton::Secondary)
        }
        PingTrigger::AltShiftRight => {
            i.modifiers.alt
                && i.modifiers.shift
                && !i.modifiers.ctrl
                && !i.modifiers.command
                && i.pointer.button_down(PointerButton::Secondary)
        }
    }
}

pub(super) fn trigger_uses_secondary(trigger: PingTrigger) -> bool {
    !matches!(trigger, PingTrigger::AltMiddle)
}

pub(super) fn set_archived_hint(ui: &egui::Ui, panel: &str, active_round: u32, now: i64) {
    let text = tr("Archived round is read-only. Switch to V{n} to annotate.")
        .replace("{n}", &active_round.to_string());
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            archived_hint_id(panel),
            ArchivedHint {
                text,
                until_ms: now.saturating_add(ARCHIVED_HINT_MS),
            },
        );
    });
}

fn consume_chat_hotkey(ui: &egui::Ui, hotkey: ChatHotkey) -> bool {
    if ui.ctx().egui_wants_keyboard_input() || ui.ctx().text_edit_focused() {
        return false;
    }
    match hotkey {
        ChatHotkey::Disabled => false,
        ChatHotkey::ShiftEnter => ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter)),
        ChatHotkey::CtrlEnter => ui.input_mut(|i| {
            i.consume_key(Modifiers::CTRL, Key::Enter)
                || i.consume_key(Modifiers::COMMAND, Key::Enter)
        }),
    }
}

/// Paint the viewer raid overlay clipped to `area`. No-ops cleanly when [`RaidUi`] is absent.
///
/// Returns `true` if `Escape` was consumed to close the ping wheel, lasso drag,
/// popup, HUD menu, or quick-chat bar.
#[allow(clippy::too_many_arguments)]
pub fn viewer_overlay(
    ui: &mut egui::Ui,
    cx: &mut PanelContext<'_>,
    area: Rect,
    mapping: &ViewMapping,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    time_flicks: i64,
    fps: f64,
    follow_bar_height: f32,
) -> bool {
    let prefs = bae_raid::current_raid_prefs();
    viewer_overlay_with_prefs(
        ui,
        cx,
        area,
        mapping,
        comp,
        comp_ae_id,
        time_flicks,
        fps,
        follow_bar_height,
        &prefs,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn viewer_overlay_with_prefs(
    ui: &mut egui::Ui,
    cx: &mut PanelContext<'_>,
    area: Rect,
    mapping: &ViewMapping,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    time_flicks: i64,
    fps: f64,
    follow_bar_height: f32,
    prefs: &bae_raid::RaidPrefs,
) -> bool {
    let Some(raid) = cx.resources.get::<RaidUi>().cloned() else {
        return false;
    };
    let overlay_id = viewer_overlay_id(cx.panel.as_str());
    let prev_hits = ui
        .ctx()
        .data(|d| d.get_temp::<ViewerOverlayHitRects>(overlay_id))
        .unwrap_or_default();
    let now = now_ms();
    let ui_scale = style::hud_scale(prefs);

    let collab_active = raid.effective_collab_active();
    let (rounds, active_round) = raid.read_state(|s| {
        (
            s.rounds_for(comp, comp_ae_id),
            s.active_round_for(comp, comp_ae_id),
        )
    });
    let (viewing_round, hud_hidden, chat_already_open, has_spotlight) = raid.read_draft(|d| {
        (
            d.viewing_round_for(comp, comp_ae_id, active_round),
            d.hud_hidden,
            d.hud_chat_open,
            d.spotlight_record
                .as_ref()
                .is_some_and(|(_, exp)| *exp > now),
        )
    });
    let is_archived = raid.read_state(|s| s.is_round_archived(comp, comp_ae_id, viewing_round));

    let has_open_pins = !collab_active
        && prefs.show_pins_overlay
        && (has_spotlight
            || raid.read_state(|s| {
                s.records.iter().any(|r| {
                    (r.kind == RECORD_PIN || r.kind == RECORD_REGION)
                        && r.record_round() == viewing_round
                        && r.state != bae_raid::RecordState::Archived
                        && (is_archived || is_unresolved_state(r.state))
                        && r.anchor
                            .as_ref()
                            .is_some_and(|a| anchor_matches_comp(a, comp, comp_ae_id))
                })
            }));
    let mode = ViewerHudMode::compute(collab_active, hud_hidden, has_open_pins);

    match mode {
        ViewerHudMode::Off => {
            if raid.read_draft(|d| d.has_dismissible_for(ViewerHudMode::Full) || d.hud_macros_open)
            {
                raid.mutate_draft(|d| {
                    d.close_transient_overlays();
                });
            }
            ui.ctx()
                .data_mut(|d| d.remove::<ViewerOverlayHitRects>(overlay_id));
            return false;
        }
        ViewerHudMode::PinsOnly => {
            if raid.read_draft(|d| {
                d.hud_status_menu_open
                    || d.hud_support_open
                    || d.hud_round_menu_open
                    || d.hud_settings_menu_open
                    || d.hud_reminders_open
                    || d.hud_missing_plugins_open
                    || d.hud_chat_open
                    || d.hud_macros_open
                    || d.ping_wheel.is_some()
                    || d.region_drag.is_some()
            }) {
                raid.mutate_draft(|d| {
                    d.close_streaming_overlays();
                });
            }
            let (pins, opened_popup, mut repaint) = annotations::paint_annotations(
                ui,
                cx,
                &raid,
                area,
                mapping,
                comp,
                comp_ae_id,
                time_flicks,
                fps,
                viewing_round,
                is_archived,
                now,
                ui_scale,
                style::annotation_opacity(prefs),
                false,
                false,
            );
            let (popup_rect, popup_esc, popup_repaint) = annotations::paint_pin_popup(
                ui,
                cx,
                &raid,
                area,
                mapping,
                comp,
                comp_ae_id,
                fps,
                active_round,
                is_archived,
                now,
                ui_scale,
                prev_hits.popup,
                opened_popup,
            );
            repaint.merge(popup_repaint);
            let popup_changed = match (popup_rect, prev_hits.popup) {
                (Some(a), Some(b)) => !rects_close(a, b),
                (None, None) => false,
                _ => true,
            };
            let hit_rects = ViewerOverlayHitRects {
                pins,
                popup: popup_rect,
                ..Default::default()
            };
            ui.ctx().data_mut(|d| d.insert_temp(overlay_id, hit_rects));
            if popup_changed {
                repaint.merge(RepaintNeed::Immediate);
            }
            repaint.schedule(ui.ctx());
            return popup_esc;
        }
        ViewerHudMode::Zen => {
            if raid.read_draft(|d| d.has_dismissible_for(ViewerHudMode::Full) || d.hud_macros_open)
            {
                raid.mutate_draft(|d| {
                    d.close_transient_overlays();
                });
            }
            let (bar_rect, repaint) = capsule::paint_restore_pill(
                ui,
                &raid,
                prefs,
                area,
                follow_bar_height,
                prev_hits.hud_bar,
            );
            let hit_rects = ViewerOverlayHitRects {
                hud_bar: bar_rect,
                ..Default::default()
            };
            ui.ctx().data_mut(|d| d.insert_temp(overlay_id, hit_rects));
            repaint.schedule(ui.ctx());
            return false;
        }
        ViewerHudMode::Full => {}
    }

    let locked = prefs.hud_locked;
    let mut repaint = RepaintNeed::None;
    let mut consumed_esc = false;
    let mut hit_rects = ViewerOverlayHitRects {
        locked,
        ..Default::default()
    };

    if locked {
        let has_transient = raid.read_draft(|d| {
            d.hud_status_menu_open
                || d.hud_support_open
                || d.hud_round_menu_open
                || d.hud_settings_menu_open
                || d.hud_reminders_open
                || d.hud_missing_plugins_open
                || d.hud_chat_open
                || d.hud_macros_open
                || d.pin_popup.is_some()
                || d.ping_wheel.is_some()
                || d.region_drag.is_some()
        });
        if has_transient {
            raid.mutate_draft(|d| {
                d.close_transient_overlays();
            });
        }
    }

    let mut just_opened_chat = false;
    if !locked && !chat_already_open && consume_chat_hotkey(ui, prefs.chat_hotkey) {
        raid.mutate_draft(|d| {
            d.hud_chat_open = true;
            d.hud_chat_focus = true;
            d.hud_status_menu_open = false;
            d.hud_support_open = false;
            d.hud_round_menu_open = false;
            d.hud_settings_menu_open = false;
            d.hud_reminders_open = false;
            d.hud_missing_plugins_open = false;
        });
        just_opened_chat = true;
    }

    if !locked {
        annotations::handle_viewer_triggers(
            ui,
            cx,
            &raid,
            prefs,
            area,
            mapping,
            comp,
            comp_ae_id,
            time_flicks,
            is_archived,
            active_round,
            now,
            &prev_hits,
        );
        let (drag_repaint, drag_esc) =
            annotations::paint_active_region_drag(ui, cx, &raid, area, mapping, comp, ui_scale);
        repaint.merge(drag_repaint);
        consumed_esc |= drag_esc;
        annotations::paint_shift_alt_hint(ui, area, &raid, &prev_hits, ui_scale);
    }

    let cap = capsule::paint_hud_capsule(
        ui,
        cx,
        &raid,
        prefs,
        area,
        comp,
        comp_ae_id,
        time_flicks,
        follow_bar_height,
        &rounds,
        active_round,
        viewing_round,
        is_archived,
        &prev_hits,
    );
    let hud_menu = cap.status_menu.or(cap.round_menu).or(cap.settings_menu);
    hit_rects.hud_bar = if locked { None } else { cap.bar_rect };
    hit_rects.hud_menu = if locked { None } else { hud_menu };
    hit_rects.hud_status_menu = if locked { None } else { cap.status_menu };
    hit_rects.hud_round_menu = if locked { None } else { cap.round_menu };
    hit_rects.hud_settings_menu = if locked { None } else { cap.settings_menu };
    hit_rects.lock_btn = cap.lock_btn;
    #[cfg(test)]
    {
        hit_rects.hud_collapse_btn = cap.collapse_btn;
        hit_rects.hud_hide_btn = cap.hide_btn;
    }
    consumed_esc |= cap.consumed_esc;
    repaint.merge(cap.repaint);

    let room = live_room::paint_live_room_card(
        ui,
        cx,
        &raid,
        prefs,
        area,
        comp,
        comp_ae_id,
        time_flicks,
        viewing_round,
        follow_bar_height,
        cap.bar_rect,
        now,
        &prev_hits,
    );
    hit_rects.live_room = room.hit_rect;
    #[cfg(test)]
    {
        hit_rects.room_toggle_btn = room.toggle_btn;
        hit_rects.live_room_header = room.header_rect;
        hit_rects.status_badge_rect = room.status_badge_rect;
        hit_rects.return_btn_rect = room.return_btn_rect;
        hit_rects.room_chip_rows = room.chip_rows;
    }
    repaint.merge(room.repaint);

    // Smooth rectangular inward-glow borders + support warning ribbon / docked cards / action bar.
    let sup = support::paint_support_and_borders(
        ui,
        cx,
        &raid,
        prefs,
        area,
        comp,
        comp_ae_id,
        follow_bar_height,
        room.visual_rect,
        now,
    );
    hit_rects.support_cards = sup.hit_rects;
    #[cfg(test)]
    {
        hit_rects.support_ribbon_rect = sup.ribbon_rect;
        hit_rects.support_action_bar_rect = sup.action_bar_rect;
        hit_rects.red_glow_active = sup.red_glow_active;
        hit_rects.orange_glow_active = sup.orange_glow_active;
    }
    repaint.merge(sup.repaint);

    let top_left_anchor = match (room.visual_rect, sup.docked_union) {
        (Some(r), Some(d)) => Some(r.union(d)),
        (Some(r), None) => Some(r),
        (None, Some(d)) => Some(d),
        (None, None) => None,
    };

    let ban = banners::paint_top_left_banners(
        ui,
        cx,
        &raid,
        prefs,
        area,
        comp,
        comp_ae_id,
        follow_bar_height,
        cap.bar_rect,
        top_left_anchor,
        active_round,
        viewing_round,
        is_archived,
        now,
        &prev_hits,
    );
    hit_rects.banner = ban.hit_union;
    hit_rects.priority_banner = ban.priority_banner_hit;
    hit_rects.archived_pill = ban.archived_pill_hit;
    repaint.merge(ban.repaint);

    // Anchor global danmaku lanes to stable chrome (never shifting when support cards dock).
    let top_base = cap
        .bar_rect
        .into_iter()
        .chain(room.visual_rect)
        .chain(ban.visual_union)
        .map(|r| r.bottom())
        .fold(area.top() + follow_bar_height + 34.0, f32::max)
        + 8.0;
    if prefs.show_danmaku {
        let gdm = danmaku::paint_global_danmaku(ui, cx, &raid, prefs, area, top_base, now, locked);
        hit_rects.danmaku_anchors.extend(gdm.anchor_hits);
        repaint.merge(gdm.repaint);
    }

    let suppress_hover = raid.read_draft(|d| d.region_drag.is_some() || d.ping_wheel.is_some());
    let mut popup_opened_this_frame = false;
    if prefs.show_pins_overlay {
        let (pins, opened_popup, ann_repaint) = annotations::paint_annotations(
            ui,
            cx,
            &raid,
            area,
            mapping,
            comp,
            comp_ae_id,
            time_flicks,
            fps,
            viewing_round,
            is_archived,
            now,
            ui_scale,
            style::annotation_opacity(prefs),
            locked,
            suppress_hover,
        );
        hit_rects.pins = pins;
        popup_opened_this_frame = opened_popup;
        repaint.merge(ann_repaint);
    }

    repaint.merge(annotations::paint_ping_ripples(
        ui, &raid, area, mapping, comp, comp_ae_id, now, ui_scale,
    ));

    let axes_shown = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(axes_inset_id(cx.panel.as_str())))
        .unwrap_or(false);
    let chat = chat_bar::paint_hud_chat_bar(
        ui,
        cx,
        &raid,
        prefs,
        area,
        comp,
        comp_ae_id,
        time_flicks,
        just_opened_chat,
        axes_shown,
        prev_hits.chat_bar,
        prev_hits.chat_macros,
    );
    hit_rects.chat_bar = chat.hit_rect;
    hit_rects.chat_macros = chat.macros_rect;
    #[cfg(test)]
    {
        hit_rects.chat_close_btn = chat.close_btn;
    }
    consumed_esc |= chat.consumed_esc;
    repaint.merge(chat.repaint);

    if prefs.show_danmaku {
        let fallback_bottom = area.bottom()
            - style::BOTTOM_RIGHT_MARGIN_Y
            - style::bottom_pill_height(ui_scale)
            - 6.0;
        let anchor_bottom = chat.visual_rect.map_or(fallback_bottom, |r| r.top() - 6.0);
        let cdm = danmaku::paint_comp_danmaku(
            ui,
            cx,
            &raid,
            prefs,
            area,
            comp,
            comp_ae_id,
            anchor_bottom,
            now,
            locked,
        );
        hit_rects.danmaku_anchors.extend(cdm.anchor_hits);
        repaint.merge(cdm.repaint);
    }

    let rem = reminders::paint_reminders_button_and_popover(
        ui,
        cx,
        &raid,
        prefs,
        area,
        now,
        prev_hits.reminders_btn,
        prev_hits.reminders_popover,
    );
    hit_rects.reminders_btn = rem.btn_rect;
    hit_rects.reminders_popover = rem.popover_rect;
    #[cfg(test)]
    {
        hit_rects.reminder_del_rects = rem.reminder_del_rects;
    }
    repaint.merge(rem.repaint);

    let miss = reminders::paint_missing_plugins_pill_and_popover(
        ui,
        &raid,
        prefs,
        area,
        comp,
        comp_ae_id,
        rem.visual_btn_rect,
        prev_hits.missing_plugins_btn,
        prev_hits.missing_plugins_popover,
    );
    hit_rects.missing_plugins_btn = miss.btn_rect;
    hit_rects.missing_plugins_popover = miss.popover_rect;
    repaint.merge(miss.repaint);

    if !locked {
        let (popup_rect, popup_esc, popup_repaint) = annotations::paint_pin_popup(
            ui,
            cx,
            &raid,
            area,
            mapping,
            comp,
            comp_ae_id,
            fps,
            active_round,
            is_archived,
            now,
            ui_scale,
            prev_hits.popup,
            popup_opened_this_frame,
        );
        hit_rects.popup = popup_rect;
        consumed_esc |= popup_esc;
        repaint.merge(popup_repaint);

        let (wheel_repaint, wheel_esc) =
            annotations::paint_ping_wheel(ui, &raid, prefs, area, comp, comp_ae_id);
        repaint.merge(wheel_repaint);
        consumed_esc |= wheel_esc;
    }

    if !locked
        && ui.input(|i| i.pointer.button_pressed(PointerButton::Primary))
        && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
    {
        if hud_menu.is_some() {
            let on_bar = cap.bar_rect.is_some_and(|r| r.contains(pos));
            let on_menu = hud_menu.is_some_and(|r| r.contains(pos));
            if !on_bar && !on_menu {
                raid.mutate_draft(|d| {
                    d.hud_status_menu_open = false;
                    d.hud_support_open = false;
                    d.hud_round_menu_open = false;
                    d.hud_settings_menu_open = false;
                    d.settings_slices_draft = None;
                });
            }
        }
        if rem.popover_rect.is_some() && !rem.opened_this_frame {
            let on_btn = rem.btn_rect.is_some_and(|r| r.contains(pos));
            let on_pop = rem.popover_rect.is_some_and(|r| r.contains(pos));
            if !on_btn && !on_pop {
                raid.mutate_draft(|d| {
                    d.hud_reminders_open = false;
                });
            }
        }
        if miss.popover_rect.is_some() && !miss.opened_this_frame {
            let on_btn = miss.btn_rect.is_some_and(|r| r.contains(pos));
            let on_pop = miss.popover_rect.is_some_and(|r| r.contains(pos));
            if !on_btn && !on_pop {
                raid.mutate_draft(|d| {
                    d.hud_missing_plugins_open = false;
                });
            }
        }
    }

    ui.ctx().data_mut(|d| d.insert_temp(overlay_id, hit_rects));
    repaint.schedule(ui.ctx());
    consumed_esc
}
