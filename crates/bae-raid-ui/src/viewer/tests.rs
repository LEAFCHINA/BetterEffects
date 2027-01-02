use std::time::Duration;

use bae_app::Resources;
use bae_model::{AuthorId, PrimPath, Stage, Time};
use bae_raid::{
    ActiveSummon, Anchor, DanmakuChannel, PeerRaidSnapshot, RaidConnectionState, RaidPrefs,
    RaidRecord, RecordState, Reply, StatusSlot, SupportTicket, SupportTicketState,
};
use bae_ui::presence::{Collaborator, Collaborators};
use bae_ui::{Invocation, PanelContext, PanelId, PanelRequests, tr};
use egui::{Color32, Modifiers, PointerButton, Pos2, Rect, Sense, Shape, pos2, vec2};

use crate::common::status_display;
use crate::resource::{
    HudChatScope, PinPopupState, PingWheelState, RaidDraft, RaidUi, RaidUiAction, ViewMapping,
    now_ms,
};
use crate::viewer::style::TOP_RIGHT_MARGIN;
use crate::viewer::{
    RepaintNeed, ViewerHudMode, ViewerOverlayHitRects, handle_escape, is_hud_visible,
    is_ping_wheel_active, is_viewer_overlay_capturing, viewer_hud_mode, viewer_overlay_id,
    viewer_overlay_with_prefs, wants_escape,
};

struct OverlayHarness {
    ctx: egui::Context,
    stage: Stage,
    author: AuthorId,
    panel: PanelId,
    resources: Resources,
    raid: RaidUi,
    prefs: RaidPrefs,
    area: Rect,
    comp: PrimPath,
    comp_ae_id: Option<i32>,
    mapping: ViewMapping,
    last_shapes: Vec<egui::epaint::ClippedShape>,
    last_invocations: Vec<Invocation>,
    last_repaint_delay: Duration,
    canvas_clicked_count: usize,
    canvas_dragged_count: usize,
}

impl OverlayHarness {
    fn new() -> Self {
        Self::with_connection(RaidConnectionState::Connected)
    }

    fn with_connection(conn: RaidConnectionState) -> Self {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0));
        let mut resources = Resources::new();
        let raid = RaidUi::new();
        raid.set_connection(conn);
        resources.insert(raid.clone());
        let ctx = egui::Context::default();
        ctx.set_fonts(bae_ui::theme::ui_font_definitions());
        Self {
            ctx,
            stage: Stage::new(),
            author: AuthorId::system(),
            panel: PanelId::new("viewer:test"),
            resources,
            raid,
            prefs: RaidPrefs::default(),
            area,
            comp: PrimPath::new("/comps/main").unwrap(),
            comp_ae_id: Some(1),
            mapping: ViewMapping {
                origin: pos2(100.0, 60.0),
                scale: 1.0,
                aspect: 1.0,
            },
            last_shapes: Vec::new(),
            last_invocations: Vec::new(),
            last_repaint_delay: Duration::MAX,
            canvas_clicked_count: 0,
            canvas_dragged_count: 0,
        }
    }

    fn run_frame(&mut self, events: Vec<egui::Event>) {
        self.run_frame_raw(events);
    }

    fn run_frame_with_mods(&mut self, mut events: Vec<egui::Event>, modifiers: Modifiers) {
        events.insert(0, egui::Event::ModifiersChanged(modifiers));
        self.run_frame_raw(events);
    }

    fn run_frame_raw(&mut self, events: Vec<egui::Event>) {
        let raw = egui::RawInput {
            screen_rect: Some(self.area),
            focused: true,
            events,
            ..Default::default()
        };
        let area = self.area;
        let stage = &self.stage;
        let author = &self.author;
        let panel = &self.panel;
        let resources = &self.resources;
        let comp = &self.comp;
        let comp_ae_id = self.comp_ae_id;
        let mapping = &self.mapping;
        let prefs = &self.prefs;
        let mut canvas_clicked = false;
        let mut canvas_dragged = false;
        let mut captured_invocations = Vec::new();
        let mut output = self.ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    let resp = ui.allocate_rect(area, Sense::click_and_drag());
                    canvas_clicked = resp.clicked();
                    canvas_dragged = resp.dragged();
                    let mut requests = PanelRequests::default();
                    let mut cx =
                        PanelContext::new(panel, "Viewer", stage, author, resources, &mut requests);
                    let _ = viewer_overlay_with_prefs(
                        ui, &mut cx, area, mapping, comp, comp_ae_id, 0, 24.0, 0.0, prefs,
                    );
                    captured_invocations = requests.invocations;
                });
        });
        if canvas_clicked {
            self.canvas_clicked_count += 1;
        }
        if canvas_dragged {
            self.canvas_dragged_count += 1;
        }
        if !captured_invocations.is_empty() {
            self.last_invocations.extend(captured_invocations);
        }
        self.last_repaint_delay = output
            .viewport_output
            .values()
            .next()
            .map_or(Duration::MAX, |v| v.repaint_delay);
        output.textures_delta.clear();
        self.last_shapes = output.shapes;
    }

    fn is_capturing_at(&self, pos: Pos2) -> bool {
        let raw = egui::RawInput {
            screen_rect: Some(self.area),
            focused: true,
            events: vec![egui::Event::PointerMoved(pos)],
            ..Default::default()
        };
        let area = self.area;
        let panel = self.panel.as_str();
        let resources = &self.resources;
        let mut capturing = false;
        let mut output = self.ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    capturing = is_viewer_overlay_capturing(ui, resources, panel, area);
                });
        });
        output.textures_delta.clear();
        capturing
    }

    fn settle(&mut self) {
        self.run_frame(Vec::new());
        self.run_frame(Vec::new());
    }

    fn click(&mut self, pos: Pos2) {
        self.run_frame(vec![egui::Event::PointerMoved(pos)]);
        self.run_frame(vec![egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        self.run_frame(vec![egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        self.settle();
    }

    fn hit_rects(&self) -> ViewerOverlayHitRects {
        self.ctx
            .data(|d| d.get_temp::<ViewerOverlayHitRects>(viewer_overlay_id(self.panel.as_str())))
            .unwrap_or_default()
    }

    fn find_text_opt(&self, needle: &str, within: Option<Rect>) -> Option<Pos2> {
        fn walk(
            shape: &Shape,
            needle: &str,
            within: Option<Rect>,
            exact_only: bool,
        ) -> Option<Pos2> {
            match shape {
                Shape::Text(t) => {
                    let text = t.galley.job.text.as_str();
                    let matched = if exact_only {
                        text == needle
                    } else {
                        text.contains(needle)
                    };
                    let center = t.visual_bounding_rect().center();
                    if matched && within.is_none_or(|r| r.contains(center)) {
                        Some(center)
                    } else {
                        None
                    }
                }
                Shape::Vec(items) => items
                    .iter()
                    .find_map(|s| walk(s, needle, within, exact_only)),
                _ => None,
            }
        }
        self.last_shapes
            .iter()
            .find_map(|c| walk(&c.shape, needle, within, true))
            .or_else(|| {
                self.last_shapes
                    .iter()
                    .find_map(|c| walk(&c.shape, needle, within, false))
            })
    }

    fn find_text_center(&self, needle: &str, within: Option<Rect>) -> Pos2 {
        if let Some(pos) = self.find_text_opt(needle, within) {
            return pos;
        }
        let mut seen = Vec::new();
        fn collect(shape: &Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                Shape::Text(t) => out.push((t.galley.job.text.clone(), t.visual_bounding_rect())),
                Shape::Vec(items) => {
                    for s in items {
                        collect(s, out);
                    }
                }
                _ => {}
            }
        }
        for c in &self.last_shapes {
            collect(&c.shape, &mut seen);
        }
        panic!("could not find rendered text {needle:?} within {within:?}; seen={seen:?}");
    }
}

#[test]
fn idle_collab_frame_with_peers_online_triggers_zero_repaints() {
    let mut h = OverlayHarness::new();
    h.raid.mutate_state(|s| {
        s.peers.insert(
            "peer-1".into(),
            PeerRaidSnapshot {
                client_id: "peer-1".into(),
                name: "Alice".into(),
                color: [90, 200, 140],
                status: None,
                ready_vote: None,
                plugins: None,
            },
        );
    });
    h.settle();
    h.run_frame(Vec::new());
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "idle collab frame with peers online must NOT request repaints, got {:?}",
        h.last_repaint_delay
    );
}

#[test]
fn solo_mode_renders_clean_viewport_and_zero_capture() {
    let mut h = OverlayHarness::with_connection(RaidConnectionState::Solo);
    h.settle();
    h.run_frame(Vec::new());
    assert!(!is_hud_visible(&h.resources));
    let hits = h.hit_rects();
    assert!(hits.hud_bar.is_none());
    assert!(hits.live_room.is_none());
    assert!(hits.chat_bar.is_none());
    assert!(hits.reminders_btn.is_none());
    assert!(!h.is_capturing_at(pos2(100.0, 20.0)));
    assert!(!h.is_capturing_at(pos2(1240.0, 20.0)));
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "solo mode with zero pins must not request repaints, got {:?}",
        h.last_repaint_delay
    );

    // Alt+Middle held must NOT activate ping wheel in Solo mode.
    let raw = egui::RawInput {
        screen_rect: Some(h.area),
        focused: true,
        events: vec![egui::Event::PointerButton {
            pos: pos2(400.0, 300.0),
            button: PointerButton::Middle,
            pressed: true,
            modifiers: Modifiers {
                alt: true,
                ..Default::default()
            },
        }],
        ..Default::default()
    };
    let resources = &h.resources;
    let mut wheel_active = true;
    let mut output = h.ctx.run_ui(raw, |ui| {
        wheel_active = is_ping_wheel_active(ui, resources);
    });
    output.textures_delta.clear();
    assert!(!wheel_active, "Solo mode must never swallow Alt+Middle");

    // Adding an open persistent pin renders only that pin without streaming HUD clutter.
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([120.0, 120.0]),
        None,
        None,
    );
    let pin = RaidRecord::new_pin_in_round(anchor, "Fix seam", "", "alice", 1, 1, now_ms());
    h.raid.mutate_state(|s| s.records.push(pin));
    h.settle();
    let hits = h.hit_rects();
    assert_eq!(hits.pins.len(), 1);
    assert!(hits.hud_bar.is_none());
    assert!(hits.live_room.is_none());
    assert!(hits.chat_bar.is_none());
    assert!(hits.reminders_btn.is_none());

    // Resolving the last open pin while its popup is open must clear stale wants_escape.
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Viewing {
            record_id: "stale-pin".into(),
            reply_draft: String::new(),
            reply_mentions: Vec::new(),
            closing_since_ms: None,
        });
    });
    assert!(wants_escape(&h.resources));
    h.raid.mutate_state(|s| s.records.clear());
    h.settle();
    assert!(
        !wants_escape(&h.resources),
        "Solo Off mode must clear stale pin_popup so wants_escape does not stick"
    );
    assert!(h.raid.read_draft(|d| d.pin_popup.is_none()));
}

#[test]
fn ping_wheel_center_release_cancels_without_opening_drop_pin() {
    let mut h = OverlayHarness::new();
    let center = pos2(500.0, 360.0);
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([400.0, 300.0]),
        None,
        None,
    );
    h.raid.mutate_draft(|d| {
        d.ping_wheel = Some(PingWheelState {
            center,
            anchor: anchor.clone(),
            via_secondary: false,
            at_submenu_open: false,
        });
    });

    // Hold middle button at center, then release middle button at center.
    h.run_frame(vec![egui::Event::PointerButton {
        pos: center,
        button: PointerButton::Middle,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    h.run_frame(vec![egui::Event::PointerButton {
        pos: center,
        button: PointerButton::Middle,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);

    assert!(
        h.raid.read_draft(|d| d.ping_wheel.is_none()),
        "releasing trigger on center must close wheel"
    );
    assert!(
        h.raid.read_draft(|d| d.pin_popup.is_none()),
        "releasing trigger on wheel center must cancel cleanly without opening Drop Pin"
    );
}

#[test]
fn reset_for_project_clears_transient_draft_and_preserves_hud_hidden() {
    let raid = RaidUi::new();
    raid.set_connection(RaidConnectionState::Connected);
    let comp = PrimPath::new("/comps/shot1").unwrap();
    raid.mutate_draft(|d| {
        d.hud_hidden = true;
        d.hud_room_expanded = false;
        d.hud_chat_open = true;
        d.hud_chat_text = "draft".into();
        d.hud_status_menu_open = true;
        d.hud_round_menu_open = true;
        d.hud_settings_menu_open = true;
        d.hud_macros_open = true;
        d.reply_drafts.insert("r1".into(), "pending reply".into());
        d.set_viewing_round(&comp, Some(7), Some(2));
        d.active_comp_hint = Some(comp.clone());
    });
    raid.push_action(RaidUiAction::SavePrefs(RaidPrefs::default()));
    raid.push_action(RaidUiAction::OpenBoardTab);

    raid.reset_for_project();

    assert_eq!(raid.read_state(|s| s.connection), RaidConnectionState::Solo);
    raid.read_draft(|d| {
        assert!(
            d.hud_hidden,
            "hud_hidden must persist across project switch"
        );
        assert!(
            !d.hud_room_expanded,
            "hud_room_expanded must persist across project switch"
        );
        assert!(!d.hud_chat_open);
        assert!(d.hud_chat_text.is_empty());
        assert!(!d.hud_status_menu_open);
        assert!(!d.hud_round_menu_open);
        assert!(!d.hud_settings_menu_open);
        assert!(!d.hud_macros_open);
        assert!(d.reply_drafts.is_empty());
        assert!(d.viewing_round.is_empty());
        assert!(d.active_comp_hint.is_none());
    });
    let remaining = raid.drain_actions();
    assert_eq!(remaining.len(), 1);
    assert!(matches!(remaining[0], RaidUiAction::SavePrefs(_)));
}

#[test]
fn zen_mode_hide_hud_and_restore_pill() {
    let mut h = OverlayHarness::new();
    h.settle();
    let hide_btn = h
        .hit_rects()
        .hud_hide_btn
        .expect("hide HUD button should exist");
    h.click(hide_btn.center());
    assert!(h.raid.read_draft(|d| d.hud_hidden));
    let zen_mode = viewer_hud_mode(&h.resources, false);
    assert_eq!(zen_mode, ViewerHudMode::Zen);
    assert!(!zen_mode.shows_streaming_chrome());
    assert!(
        zen_mode.offsets_top_right_fps(),
        "Zen mode must keep top-right FPS offset clear of restore pill"
    );
    assert!(is_hud_visible(&h.resources));

    let hits = h.hit_rects();
    assert!(hits.hud_bar.is_some(), "restore pill should be visible");
    assert!(hits.live_room.is_none());
    assert!(hits.chat_bar.is_none());
    assert!(hits.reminders_btn.is_none());

    let restore = hits.hud_bar.expect("restore pill rect");
    h.click(restore.center());
    assert!(!h.raid.read_draft(|d| d.hud_hidden));
    assert_eq!(viewer_hud_mode(&h.resources, false), ViewerHudMode::Full);
    assert!(is_hud_visible(&h.resources));
}

#[test]
fn comp_danmaku_static_mid_phase_sleeps_instead_of_vsync_spin() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    h.raid.mutate_state(|s| {
        s.danmaku.push_back(bae_raid::DanmakuItem {
            id: "dm-1".into(),
            channel: DanmakuChannel::Comp,
            sender_name: "Bob".into(),
            color: [90, 180, 240],
            text: "looks good".into(),
            anchor: None,
            comp_ae_id: Some(1),
            comp_path: Some(h.comp.clone()),
            created_ms: now - 1_500,
            duration_ms: 8_000,
            lane: 0,
        });
    });
    h.settle();
    h.run_frame(Vec::new());
    assert!(
        h.last_repaint_delay >= Duration::from_millis(1_000),
        "static mid-phase comp danmaku should sleep via request_repaint_after, got {:?}",
        h.last_repaint_delay
    );
}

#[test]
fn handle_escape_consumes_topmost_raid_overlay() {
    let h = OverlayHarness::new();
    h.raid.mutate_draft(|d| d.hud_chat_open = true);
    let raw = egui::RawInput {
        screen_rect: Some(h.area),
        focused: true,
        events: vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        ..Default::default()
    };
    let resources = &h.resources;
    let mut consumed = false;
    let mut tool_saw_esc = true;
    let mut output = h.ctx.run_ui(raw, |ui| {
        consumed = handle_escape(ui, resources);
        tool_saw_esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
    });
    output.textures_delta.clear();
    assert!(consumed);
    assert!(
        !tool_saw_esc,
        "consumed Escape must not leak to viewer tools"
    );
    assert!(!h.raid.read_draft(|d| d.hud_chat_open));
}

#[test]
fn repaint_need_merges_to_most_urgent() {
    let mut n = RepaintNeed::None;
    n.merge(RepaintNeed::After(Duration::from_secs(4)));
    assert_eq!(n, RepaintNeed::After(Duration::from_secs(4)));
    n.merge(RepaintNeed::After(Duration::from_secs(2)));
    assert_eq!(n, RepaintNeed::After(Duration::from_secs(2)));
    n.merge(RepaintNeed::Immediate);
    assert_eq!(n, RepaintNeed::Immediate);
    n.merge(RepaintNeed::After(Duration::from_millis(50)));
    assert_eq!(n, RepaintNeed::Immediate);
}

#[test]
fn hud_capsule_menus_chat_and_banner_buttons_receive_real_clicks() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let summon_anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        None,
        None,
        None,
    );
    h.raid.mutate_state(|s| {
        s.active_summon = Some(ActiveSummon {
            id: "summon-1".into(),
            client_id: "peer-1".into(),
            author_name: "Alice".into(),
            color: [86, 166, 245],
            message: "Check this frame".into(),
            anchor: summon_anchor,
            ts_ms: now,
            expires_ms: now + 60_000,
        });
    });

    h.settle();
    let hits = h.hit_rects();
    let hud_bar = hits.hud_bar.expect("hud_bar should be rendered");
    let banner = hits
        .priority_banner
        .expect("priority_banner should be rendered");
    let live_room = hits.live_room.expect("live_room should be rendered");
    assert!(
        banner.top() >= live_room.bottom(),
        "priority banner ({}) must stack cleanly below live room card ({})",
        banner.top(),
        live_room.bottom()
    );

    let canvas_before = h.canvas_clicked_count;
    let pad_pos = pos2(hud_bar.left() + 3.0, hud_bar.center().y);
    h.click(pad_pos);
    assert_eq!(
        h.canvas_clicked_count, canvas_before,
        "HUD bar padding click leaked through to canvas"
    );

    let (_, status_label) = status_display(None);
    let status_pos = h.find_text_center(&status_label, Some(hud_bar));
    h.click(status_pos);
    assert!(
        h.raid.read_draft(|d| d.hud_status_menu_open),
        "Status button click should open status menu"
    );
    let status_menu = h
        .hit_rects()
        .hud_status_menu
        .expect("status menu rect should be recorded");
    assert!(
        h.find_text_opt(tr("Ready check"), Some(status_menu))
            .is_none(),
        "Ready check must be removed from top-right status popover"
    );
    assert!(
        h.find_text_opt(tr("Summon party"), Some(status_menu))
            .is_none(),
        "Summon party must be removed from top-right status popover"
    );
    let hold_pos = h.find_text_center(tr("Hold this comp"), Some(status_menu));
    h.click(hold_pos);
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::SetCautionComp { active: true, .. })),
        "Hold this comp click should queue SetCautionComp, got {actions:?}"
    );
    let status_menu = h
        .hit_rects()
        .hud_status_menu
        .expect("status menu rect should remain open");
    let help_pos = h.find_text_center(tr("Need help"), Some(status_menu));
    h.click(help_pos);
    assert!(
        h.raid.read_draft(|d| d.hud_support_open),
        "Clicking Need help should expand inline support input"
    );
    let status_menu = h
        .hit_rects()
        .hud_status_menu
        .expect("expanded status menu rect");
    let send_pos = h.find_text_center(tr("Send"), Some(status_menu));
    h.click(send_pos);
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::OpenSupport { .. })),
        "Sending inline support input should queue OpenSupport, got {actions:?}"
    );

    let hud_bar = h
        .hit_rects()
        .hud_bar
        .expect("hud_bar should remain visible");
    let round_pos = h.find_text_center("V1", Some(hud_bar));
    h.click(round_pos);
    assert!(
        h.raid.read_draft(|d| d.hud_round_menu_open),
        "Round button click should open round menu"
    );
    assert!(
        !h.raid.read_draft(|d| d.hud_status_menu_open),
        "Opening round menu should close status menu"
    );

    let hud_bar = h
        .hit_rects()
        .hud_bar
        .expect("hud_bar should remain visible");
    let pins_pos = h.find_text_center(tr("HUD Pins"), Some(hud_bar));
    h.click(pins_pos);
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::SavePrefs(p) if !p.show_pins_overlay)),
        "HUD Pins click should queue SavePrefs(show_pins_overlay=false), got {actions:?}"
    );

    let dm_pos = h.find_text_center(tr("Danmaku"), Some(hud_bar));
    h.click(dm_pos);
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::SavePrefs(p) if !p.show_danmaku)),
        "Danmaku click should queue SavePrefs(show_danmaku=false), got {actions:?}"
    );

    let sound_pos = h.find_text_center(tr("HUD Sound"), Some(hud_bar));
    h.click(sound_pos);
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::SavePrefs(p) if p.mute)),
        "HUD Sound click should queue SavePrefs(mute=true), got {actions:?}"
    );

    let settings_pos = h.find_text_center(tr("HUD Settings"), Some(hud_bar));
    h.click(settings_pos);
    assert!(
        h.raid.read_draft(|d| d.hud_settings_menu_open),
        "HUD Settings button click should open settings menu"
    );
    let settings_menu = h
        .hit_rects()
        .hud_settings_menu
        .expect("settings menu rect should be recorded");
    let scale_150_pos = h.find_text_center("150%", Some(settings_menu));
    h.click(scale_150_pos);
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::SavePrefs(p) if (p.hud_scale - 1.5).abs() < 1e-4)),
        "150% preset click should queue SavePrefs(hud_scale=1.5), got {actions:?}"
    );

    let collapse_rect = h
        .hit_rects()
        .hud_collapse_btn
        .expect("collapse button rect should be recorded");
    h.click(collapse_rect.center());
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::SavePrefs(p) if !p.hud_expanded)),
        "Collapse button click should queue SavePrefs(hud_expanded=false), got {actions:?}"
    );

    let chat_pill = h
        .hit_rects()
        .chat_bar
        .expect("collapsed chat pill should exist");
    let chat_hint = tr("Post danmaku ({key})").replace("{key}", "Shift+Enter");
    let open_chat_pos = h.find_text_center(&chat_hint, Some(chat_pill));
    h.click(open_chat_pos);
    assert!(
        h.raid.read_draft(|d| d.hud_chat_open),
        "Collapsed chat button should open expanded chat bar"
    );

    let chat_bar = h
        .hit_rects()
        .chat_bar
        .expect("expanded chat bar should exist");
    let scope_pos = h.find_text_center(tr("This room"), Some(chat_bar));
    h.click(scope_pos);
    assert_eq!(
        h.raid.read_draft(|d| d.hud_chat_scope),
        HudChatScope::Global,
        "Scope button should flip Comp -> Global"
    );

    let chat_bar = h
        .hit_rects()
        .chat_bar
        .expect("expanded chat bar should exist");
    let at_pos = h.find_text_center("@", Some(chat_bar));
    h.click(at_pos);
    assert!(
        h.raid.read_draft(|d| d.hud_chat_attach_anchor),
        "'@' button should toggle hud_chat_attach_anchor"
    );

    let chat_bar = h
        .hit_rects()
        .chat_bar
        .expect("expanded chat bar should exist");
    let macros_pos = h.find_text_center(tr("Quick phrases"), Some(chat_bar));
    h.click(macros_pos);
    assert!(
        h.raid.read_draft(|d| d.hud_macros_open),
        "Quick phrases button should open hud_macros_open"
    );

    let close_rect = h
        .hit_rects()
        .chat_close_btn
        .expect("chat close button rect should be recorded");
    h.click(close_rect.center());
    assert!(
        !h.raid.read_draft(|d| d.hud_chat_open),
        "Close icon button should close expanded chat bar"
    );

    let dismiss_pos = h.find_text_center(tr("Dismiss"), Some(banner));
    h.click(dismiss_pos);
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::DismissBanner { .. })),
        "Dismiss button click should queue DismissBanner, got {actions:?}"
    );

    assert_eq!(
        h.canvas_clicked_count, canvas_before,
        "No overlay button click should leak through to canvas"
    );
    assert_eq!(
        h.canvas_dragged_count, 0,
        "No overlay click should drag the underlying canvas"
    );
}

#[test]
fn top_right_anchor_stays_locked_at_scale_1_and_2() {
    let mut h = OverlayHarness::new();
    let expected_right = h.area.right() - TOP_RIGHT_MARGIN;
    let mut widths = Vec::new();

    for (scale, max_ratio) in [(1.0_f32, 0.60_f32), (2.0_f32, 0.85_f32)] {
        h.prefs.hud_scale = scale;
        h.raid.mutate_draft(|d| {
            d.hud_status_menu_open = false;
            d.hud_round_menu_open = false;
            d.hud_settings_menu_open = false;
        });
        h.run_frame(Vec::new());
        let hud_bar = h
            .hit_rects()
            .hud_bar
            .expect("hud_bar should exist on frame 0");
        assert!(
            (hud_bar.right() - expected_right).abs() <= 1.0,
            "hud_bar right edge drifted at scale {scale}: got {}, expected {expected_right}",
            hud_bar.right()
        );
        assert!(
            hud_bar.width() < h.area.width() * max_ratio,
            "hud_bar stretched instead of shrinking to content at scale {scale}: width={}",
            hud_bar.width()
        );
        widths.push(hud_bar.width());

        h.raid.mutate_draft(|d| d.hud_settings_menu_open = true);
        h.settle();
        let menu = h
            .hit_rects()
            .hud_settings_menu
            .expect("settings menu should exist");
        assert!(
            (menu.right() - expected_right).abs() <= 1.0,
            "settings menu right edge drifted at scale {scale}: got {}, expected {expected_right}",
            menu.right()
        );
    }
    assert!(
        widths[1] > widths[0],
        "expected scale 2.0 capsule ({}) wider than scale 1.0 ({})",
        widths[1],
        widths[0]
    );
}

#[test]
fn live_room_card_toggles_and_peer_chip_jumps_with_goto() {
    let mut h = OverlayHarness::new();
    let other_comp = PrimPath::new("/comps/shot_02").unwrap();
    let target_time = Time::from_seconds(2.0);
    let collaborators = Collaborators::default();
    collaborators.set(vec![Collaborator {
        id: "peer-alice".into(),
        name: "Alice".into(),
        author: None,
        color: Color32::from_rgb(90, 200, 140),
        playhead: Some((other_comp.clone(), target_time)),
        ..Default::default()
    }]);
    h.resources.insert(collaborators);
    h.raid.mutate_state(|s| {
        s.peers.insert(
            "peer-alice".into(),
            PeerRaidSnapshot {
                client_id: "peer-alice".into(),
                name: "Alice".into(),
                color: [90, 200, 140],
                status: Some(StatusSlot {
                    tag: "auto_grading".into(),
                    note: None,
                    busy_comp_ae_id: None,
                    busy_comp_path: None,
                    caution: false,
                    auto: true,
                    updated_ms: now_ms(),
                }),
                ready_vote: None,
                plugins: None,
            },
        );
    });

    h.settle();
    let room = h
        .hit_rects()
        .live_room
        .expect("live room card should be rendered");
    let _ = h.find_text_center(&tr("{n} online").replace("{n}", "2"), Some(room));

    let badge = h
        .hit_rects()
        .status_badge_rect
        .expect("viewport status badge should be rendered");
    assert!(
        h.hit_rects().return_btn_rect.is_none(),
        "top-left Return button must stay hidden before jumping away"
    );
    let _ = h.find_text_center(tr("Clear status"), Some(badge));
    let canvas_before = h.canvas_clicked_count;
    h.click(badge.center());
    assert_eq!(
        h.raid.active_tab(),
        0,
        "Clicking viewport status badge should switch Collaborators panel to Annotations tab (0)"
    );
    assert_eq!(h.canvas_clicked_count, canvas_before);

    let _ = h.find_text_center("shot_02", Some(room));
    let _ = h.find_text_center("Adjusting", Some(room));
    let alice_pos = h.find_text_center("Alice", Some(room));
    h.click(alice_pos);
    assert!(
        h.last_invocations.iter().any(|inv| {
            inv.id == bae_actions::ids::UI_GOTO
                && Anchor::from_json_value(&inv.params).is_some_and(|a| {
                    a.comp_path == other_comp && a.time_flicks == Some(target_time.flicks())
                })
        }),
        "Clicking peer chip should invoke UI_GOTO to Alice's comp/time, got {:?}",
        h.last_invocations
    );
    assert!(
        h.raid.read_draft(|d| d
            .return_anchor
            .as_ref()
            .is_some_and(|a| a.comp_path == h.comp)),
        "Jumping to peer chip must record local return_anchor"
    );
    assert_eq!(h.canvas_clicked_count, canvas_before);

    // Top-left Return pill appears directly beside the status badge; clicking it jumps back.
    h.last_invocations.clear();
    h.settle();
    let badge = h
        .hit_rects()
        .status_badge_rect
        .expect("status badge should exist");
    let ret_btn = h
        .hit_rects()
        .return_btn_rect
        .expect("top-left Return pill must appear after jumping away");
    assert!(
        ret_btn.left() >= badge.right(),
        "Return pill ({}) must sit right beside status badge ({})",
        ret_btn.left(),
        badge.right()
    );
    h.click(ret_btn.center());
    assert!(
        h.last_invocations.iter().any(|inv| {
            inv.id == bae_actions::ids::UI_GOTO
                && Anchor::from_json_value(&inv.params)
                    .is_some_and(|a| a.comp_path == h.comp && a.time_flicks == Some(0))
        }),
        "Clicking top-left Return pill must invoke UI_GOTO back to saved return_anchor, got {:?}",
        h.last_invocations
    );
    assert!(
        h.raid.read_draft(|d| d.return_anchor.is_none()),
        "Returning via top-left Return pill must clear return_anchor"
    );
    h.settle();
    assert!(
        h.hit_rects().return_btn_rect.is_none(),
        "Return pill must hide once return_anchor is cleared"
    );

    // Secondary shortcut: jump again, then self chip `↩` also jumps back cleanly.
    let room = h
        .hit_rects()
        .live_room
        .expect("live room card should be rendered");
    let alice_pos = h.find_text_center("Alice", Some(room));
    h.click(alice_pos);
    h.last_invocations.clear();
    h.settle();
    let room = h
        .hit_rects()
        .live_room
        .expect("live room card should be rendered");
    let self_chip_ret = h.find_text_center("↩", Some(room));
    h.click(self_chip_ret);
    assert!(
        h.last_invocations.iter().any(|inv| {
            inv.id == bae_actions::ids::UI_GOTO
                && Anchor::from_json_value(&inv.params)
                    .is_some_and(|a| a.comp_path == h.comp && a.time_flicks == Some(0))
        }),
        "Clicking self chip must invoke UI_GOTO back to saved return_anchor, got {:?}",
        h.last_invocations
    );
    assert!(
        h.raid.read_draft(|d| d.return_anchor.is_none()),
        "Returning via self chip must clear return_anchor"
    );

    let toggle = h
        .hit_rects()
        .room_toggle_btn
        .expect("room toggle button rect should be recorded");
    h.click(toggle.center());
    assert!(
        !h.raid.read_draft(|d| d.hud_room_expanded),
        "Chevron click should collapse room card"
    );
    let toggle = h
        .hit_rects()
        .room_toggle_btn
        .expect("room toggle button rect should remain recorded");
    h.click(toggle.center());
    assert!(
        h.raid.read_draft(|d| d.hud_room_expanded),
        "Second chevron click should re-expand room card"
    );
    assert_eq!(h.canvas_clicked_count, canvas_before);
}

#[test]
fn reminders_button_mentions_badge_popover_jump_and_mark_read() {
    let mut h = OverlayHarness::with_connection(RaidConnectionState::Solo);
    h.raid.mutate_draft(|d| d.solo_collab_enabled = true);
    h.raid.mutate_state(|s| {
        s.set_local_identity("local-1", "Zihua", [90, 200, 140]);
    });
    h.settle();

    // Open Creating popup and pick self in @Mention chip (solo loop).
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(24_000),
        Some([260.0, 200.0]),
        None,
        None,
    );
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Creating {
            anchor: anchor.clone(),
            rect: None,
            points: None,
            title: "Check edge".into(),
            body: "soften matte".into(),
            mentions: Vec::new(),
        });
    });
    h.settle();
    let popup_rect = h.hit_rects().popup.expect("creating popup rect");
    let chip_pos = h.find_text_center("@Zihua", Some(popup_rect));
    h.click(chip_pos);
    let save_pos = h.find_text_center(tr("Add pin"), Some(popup_rect));
    h.click(save_pos);

    let created = h
        .raid
        .drain_actions()
        .into_iter()
        .find_map(|a| match a {
            RaidUiAction::UpsertRecord(r) => Some(r),
            _ => None,
        })
        .expect("saving pin with mention should emit UpsertRecord");
    assert_eq!(
        created.author, "Zihua",
        "must stamp real local_name instead of legacy 'user'"
    );
    assert_eq!(created.mentions().len(), 1);
    assert_eq!(created.mentions()[0].client_id, "local-1");
    let created_id = created.id.clone();

    // Also add a second record mentioning Zihua to verify Mark all read & unread badge = 2.
    let mut second =
        RaidRecord::new_pin_in_round(anchor, "Second note", "", "user", 1, 2, now - 2_000);
    second.add_mention(bae_raid::RecordMention {
        client_id: "local-1".into(),
        name: "Zihua".into(),
        by: "Alice".into(),
        ts_ms: now - 1_500,
    });
    h.raid.mutate_state(|s| {
        let _ = s.set_records(vec![created, second]);
    });
    h.settle();
    h.run_frame(Vec::new());

    let rem_btn = h
        .hit_rects()
        .reminders_btn
        .expect("bottom-right reminders button should exist");
    let _ = h.find_text_center("2", Some(rem_btn));
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "unread reminders badge must emit zero idle repaints, got {:?}",
        h.last_repaint_delay
    );

    // Click Reminders button -> opens upward popover and captures canvas clicks.
    let canvas_before = h.canvas_clicked_count;
    h.click(rem_btn.center());
    assert_eq!(h.canvas_clicked_count, canvas_before);
    let pop = h
        .hit_rects()
        .reminders_popover
        .expect("reminders popover rect should exist");
    assert!(h.is_capturing_at(pop.center()));
    let _ = h.find_text_center("Check edge", Some(pop));
    let _ = h.find_text_center(
        &tr("{name} mentioned you").replace("{name}", "Alice"),
        Some(pop),
    );

    // Clicking a row jumps to its anchor, spotlights it, marks read, and closes popover.
    let item_pos = h.find_text_center("Check edge", Some(pop));
    h.click(item_pos);
    assert_eq!(h.canvas_clicked_count, canvas_before);
    assert!(!h.raid.read_draft(|d| d.hud_reminders_open));
    assert_eq!(h.raid.read_state(|s| s.unread_reminder_count()), 1);
    assert!(h.raid.read_draft(|d| {
        d.spotlight_record
            .as_ref()
            .is_some_and(|(id, _)| id == &created_id)
    }));
    assert!(
        h.last_invocations.iter().any(|inv| {
            inv.id == bae_actions::ids::UI_GOTO
                && Anchor::from_json_value(&inv.params)
                    .is_some_and(|a| a.time_flicks == Some(24_000))
        }),
        "Clicking reminder row must invoke UI_GOTO, got {:?}",
        h.last_invocations
    );

    // Reopen, verify outside click auto-closes, then reopen and click Mark all read -> unread becomes 0.
    let rem_btn = h.hit_rects().reminders_btn.expect("reminders btn");
    h.click(rem_btn.center());
    assert!(
        h.raid.read_draft(|d| d.hud_reminders_open),
        "Opening click on Reminders button must keep popover open"
    );
    h.click(pos2(600.0, 360.0));
    assert!(
        !h.raid.read_draft(|d| d.hud_reminders_open),
        "Clicking outside Reminders popover must auto-close it"
    );
    let rem_btn = h.hit_rects().reminders_btn.expect("reminders btn");
    h.click(rem_btn.center());
    let pop = h.hit_rects().reminders_popover.expect("reminders popover");
    let mark_all = h.find_text_center(tr("Mark all read"), Some(pop));
    h.click(mark_all);
    assert_eq!(h.raid.read_state(|s| s.unread_reminder_count()), 0);

    // Clear spotlight and close popover -> zero idle repaint.
    h.raid.mutate_draft(|d| {
        d.spotlight_record = None;
        d.hud_reminders_open = false;
    });
    h.settle();
    h.run_frame(Vec::new());
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "idle reminders button must emit zero repaints, got {:?}",
        h.last_repaint_delay
    );
}

#[test]
fn hud_lock_passes_all_clicks_through_except_unlock_padlock() {
    let mut h = OverlayHarness::new();
    h.settle();

    let hits_unlocked = h.hit_rects();
    let live_room_pt = hits_unlocked.live_room.expect("live_room").center();
    let hud_bar = hits_unlocked.hud_bar.expect("hud_bar");
    let (_, status_label) = status_display(None);
    let status_pt = h.find_text_center(&status_label, Some(hud_bar));
    let chat_pt = hits_unlocked.chat_bar.expect("chat_bar").center();
    let reminders_pt = hits_unlocked.reminders_btn.expect("reminders_btn").center();
    let lock_btn = hits_unlocked.lock_btn.expect("lock_btn");

    let canvas_before = h.canvas_clicked_count;
    h.click(lock_btn.center());
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::SavePrefs(p) if p.hud_locked)),
        "Lock button click should emit SavePrefs(hud_locked=true), got {actions:?}"
    );
    assert_eq!(h.canvas_clicked_count, canvas_before);

    h.prefs.hud_locked = true;
    h.settle();
    let unlock_btn = h
        .hit_rects()
        .lock_btn
        .expect("unlock padlock rect must remain active while locked");
    assert!(
        (unlock_btn.right() - (h.area.right() - TOP_RIGHT_MARGIN)).abs() <= 1.0,
        "unlock button must sit flush at top-right edge"
    );

    let mut expected_canvas_clicks = canvas_before;
    for (name, pt) in [
        ("live room", live_room_pt),
        ("status pill", status_pt),
        ("chat area", chat_pt),
        ("reminders button", reminders_pt),
    ] {
        assert!(
            !h.is_capturing_at(pt),
            "is_viewer_overlay_capturing must be false over {name} while hud_locked=true"
        );
        h.click(pt);
        expected_canvas_clicks += 1;
        assert_eq!(
            h.canvas_clicked_count, expected_canvas_clicks,
            "click over {name} must pass straight through to canvas while hud_locked=true"
        );
    }

    assert!(
        h.is_capturing_at(unlock_btn.center()),
        "is_viewer_overlay_capturing must be true over unlock padlock while locked"
    );
    h.click(unlock_btn.center());
    assert_eq!(
        h.canvas_clicked_count, expected_canvas_clicks,
        "unlock padlock click must NOT leak to canvas"
    );
    let actions = h.raid.drain_actions();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::SavePrefs(p) if !p.hud_locked)),
        "Unlock padlock click should emit SavePrefs(hud_locked=false), got {actions:?}"
    );
}

#[test]
fn four_corner_pills_align_heights_and_edges() {
    let mut h = OverlayHarness::new();
    for scale in [1.0_f32, 1.25_f32, 2.0_f32] {
        h.prefs.hud_scale = scale;
        h.prefs.hud_expanded = true;
        h.prefs.hud_locked = false;
        h.raid.mutate_draft(|d| {
            d.hud_chat_open = false;
            d.hud_macros_open = false;
            d.hud_room_expanded = true;
        });
        h.settle();
        let hits = h.hit_rects();
        let room_hdr = hits
            .live_room_header
            .expect("live_room_header should be recorded");
        let hud_bar = hits.hud_bar.expect("hud_bar should be recorded");
        let chat_pill = hits.chat_bar.expect("collapsed chat pill should exist");
        let rem_btn = hits.reminders_btn.expect("reminders_btn should exist");

        assert!(
            (room_hdr.top() - hud_bar.top()).abs() <= 0.5,
            "scale {scale}: top-left ({}) and top-right ({}) top Y must match",
            room_hdr.top(),
            hud_bar.top()
        );
        assert!(
            (room_hdr.height() - hud_bar.height()).abs() <= 3.0,
            "scale {scale}: top-left height ({}) and top-right height ({}) must match within 3px",
            room_hdr.height(),
            hud_bar.height()
        );
        assert!(
            (chat_pill.bottom() - rem_btn.bottom()).abs() <= 0.5,
            "scale {scale}: collapsed chat bottom ({}) and reminders pill bottom ({}) must match",
            chat_pill.bottom(),
            rem_btn.bottom()
        );
        assert!(
            (chat_pill.height() - rem_btn.height()).abs() <= 4.0,
            "scale {scale}: collapsed chat height ({}) and reminders pill height ({}) must match within 4px",
            chat_pill.height(),
            rem_btn.height()
        );

        h.raid.mutate_draft(|d| {
            d.hud_chat_open = true;
            d.hud_macros_open = false;
        });
        h.settle();
        let hits_open = h.hit_rects();
        let chat_open = hits_open.chat_bar.expect("expanded chat bar should exist");
        let rem_btn = hits_open.reminders_btn.expect("reminders_btn should exist");
        assert!(
            (chat_open.bottom() - rem_btn.bottom()).abs() <= 0.5,
            "scale {scale}: expanded chat bottom ({}) and reminders pill bottom ({}) must match",
            chat_open.bottom(),
            rem_btn.bottom()
        );
        assert!(
            (chat_open.height() - rem_btn.height()).abs() <= 4.0,
            "scale {scale}: expanded chat height ({}) and reminders pill height ({}) must match within 4px",
            chat_open.height(),
            rem_btn.height()
        );

        let expanded_lock = hits_open.lock_btn.expect("expanded lock_btn should exist");
        let expanded_toggle = hits_open
            .hud_collapse_btn
            .expect("expanded collapse_btn should exist");
        assert!(
            expanded_lock.center().x < expanded_toggle.center().x,
            "scale {scale}: expanded lock ({}) must sit left of collapse ({})",
            expanded_lock.center().x,
            expanded_toggle.center().x
        );

        h.prefs.hud_expanded = false;
        h.settle();
        let hits_collapsed = h.hit_rects();
        let room_hdr = hits_collapsed
            .live_room_header
            .expect("live_room_header should exist");
        let hud_bar_c = hits_collapsed
            .hud_bar
            .expect("collapsed hud_bar should exist");
        let collapsed_lock = hits_collapsed
            .lock_btn
            .expect("collapsed lock_btn should exist");
        let collapsed_toggle = hits_collapsed
            .hud_collapse_btn
            .expect("collapsed expand_btn should exist");
        assert!(
            collapsed_lock.center().x < collapsed_toggle.center().x,
            "scale {scale}: collapsed lock ({}) must sit left of expand '+' ({})",
            collapsed_lock.center().x,
            collapsed_toggle.center().x
        );
        assert!(
            (expanded_toggle.center().x - collapsed_toggle.center().x).abs() <= 2.0,
            "scale {scale}: expand '+' ({}) must align with collapse '-' ({})",
            collapsed_toggle.center().x,
            expanded_toggle.center().x
        );
        assert!(
            (expanded_lock.center().x - collapsed_lock.center().x).abs() <= 2.0,
            "scale {scale}: collapsed lock ({}) must align with expanded lock ({})",
            collapsed_lock.center().x,
            expanded_lock.center().x
        );
        assert!(
            (room_hdr.top() - hud_bar_c.top()).abs() <= 0.5,
            "scale {scale}: collapsed top-right top ({}) must match top-left top ({})",
            hud_bar_c.top(),
            room_hdr.top()
        );
        assert!(
            (room_hdr.height() - hud_bar_c.height()).abs() <= 3.0,
            "scale {scale}: collapsed top-right height ({}) must match top-left height ({})",
            hud_bar_c.height(),
            room_hdr.height()
        );
    }
}

#[test]
fn draft_default_starts_unhidden() {
    assert!(!RaidDraft::default().hud_hidden);
}

#[test]
fn live_room_wraps_at_five_chips_per_row_and_turns_orange_with_open_pins() {
    let mut h = OverlayHarness::new();
    h.raid.mutate_state(|s| {
        for i in 1..=7 {
            s.peers.insert(
                format!("peer-{i}"),
                PeerRaidSnapshot {
                    client_id: format!("peer-{i}"),
                    name: format!("P{i}"),
                    color: [90, 180, 220],
                    status: None,
                    ready_vote: None,
                    plugins: None,
                },
            );
        }
        let anchor = Anchor::from_stage_paths(
            &h.stage,
            h.comp.clone(),
            None,
            None,
            Some(0),
            Some([100.0, 100.0]),
            None,
            None,
        );
        s.records.push(RaidRecord::new_pin_in_round(
            anchor.clone(),
            "Fix glow",
            "",
            "alice",
            1,
            1,
            now_ms(),
        ));
        s.records.push(RaidRecord::new_pin_in_round(
            anchor,
            "Fix seam",
            "",
            "bob",
            1,
            2,
            now_ms(),
        ));
    });
    h.settle();
    let hits = h.hit_rects();
    let rows: Vec<usize> = hits.room_chip_rows.iter().map(Vec::len).collect();
    assert_eq!(rows, vec![5, 3], "8 members must wrap strictly as [5, 3]");
    let badge = hits.status_badge_rect.expect("status badge rect");
    let _ = h.find_text_center(&tr("{n} open").replace("{n}", "2"), Some(badge));
}

#[test]
fn shift_alt_middle_freehand_lasso_auto_close_and_click_for_pin() {
    let mut h = OverlayHarness::new();
    h.settle();
    let shift_alt = Modifiers {
        shift: true,
        alt: true,
        ..Default::default()
    };

    // Holding Shift+Alt over empty canvas shows cursor hint pill.
    let p0 = pos2(400.0, 300.0);
    h.run_frame_with_mods(vec![egui::Event::PointerMoved(p0)], shift_alt);
    let _ = h.find_text_center(tr("Middle click: Pin · Drag: Lasso"), None);

    // Short press+release (< 6 px) opens Drop Pin.
    h.run_frame_with_mods(
        vec![
            egui::Event::PointerMoved(p0),
            egui::Event::PointerButton {
                pos: p0,
                button: PointerButton::Middle,
                pressed: true,
                modifiers: shift_alt,
            },
        ],
        shift_alt,
    );
    h.run_frame_with_mods(
        vec![egui::Event::PointerButton {
            pos: pos2(402.0, 301.0),
            button: PointerButton::Middle,
            pressed: false,
            modifiers: shift_alt,
        }],
        shift_alt,
    );
    assert!(matches!(
        h.raid.read_draft(|d| d.pin_popup.clone()),
        Some(PinPopupState::Creating {
            rect: None,
            points: None,
            ..
        })
    ));

    // Freehand drag forms a closed lasso with >= 3 comp-space points.
    h.raid.mutate_draft(|d| d.pin_popup = None);
    let pts = [
        pos2(300.0, 200.0),
        pos2(360.0, 200.0),
        pos2(340.0, 260.0),
        pos2(302.0, 204.0),
    ];
    h.run_frame_with_mods(
        vec![
            egui::Event::PointerMoved(pts[0]),
            egui::Event::PointerButton {
                pos: pts[0],
                button: PointerButton::Middle,
                pressed: true,
                modifiers: shift_alt,
            },
        ],
        shift_alt,
    );
    for &p in &pts[1..] {
        h.run_frame_with_mods(vec![egui::Event::PointerMoved(p)], shift_alt);
    }
    h.run_frame_with_mods(
        vec![egui::Event::PointerButton {
            pos: pts[3],
            button: PointerButton::Middle,
            pressed: false,
            modifiers: shift_alt,
        }],
        shift_alt,
    );
    let popup = h.raid.read_draft(|d| d.pin_popup.clone());
    match popup {
        Some(PinPopupState::Creating {
            points: Some(recorded),
            rect: Some(_),
            ..
        }) => {
            assert!(
                recorded.len() >= 3,
                "freehand lasso should retain >= 3 points, got {}",
                recorded.len()
            );
        }
        other => panic!("expected freehand lasso Creating popup, got {other:?}"),
    }
}

#[test]
fn completed_pin_hidden_on_canvas_and_spotlights_for_3s() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([200.0, 180.0]),
        None,
        None,
    );
    let mut rec = RaidRecord::new_pin_in_round(anchor, "Done pin", "", "alice", 1, 1, now - 10_000);
    let rec_id = rec.id.clone();
    rec.transition_state(RecordState::Resolved, "bob", now - 5_000);
    h.raid.mutate_state(|s| s.records.push(rec));

    h.settle();
    assert!(
        h.hit_rects().pins.is_empty(),
        "Completed pin must stay hidden on live viewport without spotlight"
    );

    h.raid
        .mutate_draft(|d| d.spotlight_record = Some((rec_id.clone(), now + 3_000)));
    h.run_frame(Vec::new());
    assert_eq!(
        h.hit_rects().pins.len(),
        1,
        "Active spotlight must temporarily show completed pin"
    );
    assert!(
        h.last_repaint_delay <= Duration::from_millis(20),
        "Spotlight pulse should request immediate repaint, got {:?}",
        h.last_repaint_delay
    );

    h.raid
        .mutate_draft(|d| d.spotlight_record = Some((rec_id, now - 10)));
    h.settle();
    assert!(
        h.hit_rects().pins.is_empty(),
        "Expired spotlight must hide completed pin again"
    );
    assert!(
        h.raid.read_draft(|d| d.spotlight_record.is_none()),
        "Expired spotlight must be cleared from draft"
    );
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "Cleared spotlight must settle to zero idle repaints, got {:?}",
        h.last_repaint_delay
    );
}

#[test]
fn pin_popup_completed_fades_out_and_clears() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([220.0, 200.0]),
        None,
        None,
    );
    let rec = RaidRecord::new_pin_in_round(anchor, "Check rim", "soften edge", "alice", 1, 1, now);
    let rec_id = rec.id.clone();
    h.raid.mutate_state(|s| s.records.push(rec));
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Viewing {
            record_id: rec_id.clone(),
            reply_draft: String::new(),
            reply_mentions: Vec::new(),
            closing_since_ms: None,
        });
    });

    h.settle();
    let popup_rect = h.hit_rects().popup.expect("viewing popup rect");
    let done_pos = h.find_text_center(tr("Completed"), Some(popup_rect));
    h.click(done_pos);

    let actions = h.raid.drain_actions();
    assert!(
        actions.iter().any(
            |a| matches!(a, RaidUiAction::UpsertRecord(r) if r.state == RecordState::Resolved)
        ),
        "Clicking Completed must emit UpsertRecord(Resolved), got {actions:?}"
    );
    assert!(
        matches!(
            h.raid.read_draft(|d| d.pin_popup.clone()),
            Some(PinPopupState::Viewing {
                closing_since_ms: Some(_),
                ..
            })
        ),
        "Clicking Completed must start fade-out via closing_since_ms"
    );

    // Advance past POPUP_COMPLETE_FADE_MS (~450ms) and verify automatic close + zero repaint.
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Viewing {
            record_id: rec_id,
            reply_draft: String::new(),
            reply_mentions: Vec::new(),
            closing_since_ms: Some(now - 600),
        });
    });
    h.settle();
    assert!(
        h.raid.read_draft(|d| d.pin_popup.is_none()),
        "Popup must auto-close after fade duration"
    );
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "Closed popup must emit zero idle repaints, got {:?}",
        h.last_repaint_delay
    );
}

#[test]
fn hover_preview_card_shows_author_and_formatted_text_without_click() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([300.0, 260.0]),
        None,
        None,
    );
    let mut rec = RaidRecord::new_pin_in_round(
        anchor,
        "Edge halo",
        "Reduce feather on left sleeve",
        "user",
        1,
        1,
        now - 10_000,
    );
    rec.add_mention(bae_raid::RecordMention {
        client_id: "peer-1".into(),
        name: "Alice".into(),
        by: "Zihua".into(),
        ts_ms: now - 9_000,
    });
    rec.replies.push(Reply {
        id: "r1".into(),
        author: "bob".into(),
        ts_ms: now - 5_000,
        body: "On it".into(),
    });
    h.raid.mutate_state(|s| {
        s.set_local_identity("local-1", "Zihua", [90, 200, 140]);
        s.records.push(rec);
    });
    h.settle();

    let pin_center = h.mapping.to_screen([300.0, 260.0]);
    h.run_frame(vec![egui::Event::PointerMoved(pin_center)]);
    h.run_frame(Vec::new());
    assert!(
        h.find_text_opt("user", None).is_none(),
        "Legacy 'user' author must be replaced with local display name on hover card"
    );
    let _ = h.find_text_center("Zihua", None);
    let _ = h.find_text_center("@Alice", None);
    let _ = h.find_text_center("Edge halo", None);
    let _ = h.find_text_center("Reduce feather on left sleeve", None);
    let _ = h.find_text_center("bob: On it", None);
    let _ = h.find_text_center(tr("Click to edit or reply"), None);
    assert!(
        h.raid.read_draft(|d| d.pin_popup.is_none()),
        "Hover preview must not open edit popup"
    );

    h.run_frame(vec![egui::Event::PointerMoved(pos2(900.0, 500.0))]);
    h.run_frame(Vec::new());
    assert!(
        h.find_text_opt(tr("Click to edit or reply"), None)
            .is_none(),
        "Moving pointer away must immediately dismiss hover card"
    );
}

#[test]
fn support_ticket_ribbon_dock_and_bystander_claim_downgrade() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        None,
        None,
        None,
    );

    // 0-3s Open ticket: red glow + ribbon + immediate repaint.
    h.raid.mutate_state(|s| {
        s.set_local_identity("bystander", "Cara", [120, 200, 120]);
        s.support_tickets.push(SupportTicket {
            ticket_id: "sup-1".into(),
            requester_id: "alice".into(),
            requester_name: "Alice".into(),
            requester_color: [240, 120, 120],
            message: "Key spill".into(),
            anchor: anchor.clone(),
            created_local_ms: now - 500,
            state: SupportTicketState::Open,
        });
    });
    h.settle();
    let hits = h.hit_rects();
    assert!(hits.red_glow_active);
    let ribbon_rect = hits.support_ribbon_rect.expect("warning ribbon rect");
    let action_bar_with_ribbon = hits
        .support_action_bar_rect
        .expect("in-comp action bar rect");
    assert!(
        (ribbon_rect.center().y - action_bar_with_ribbon.center().y).abs() < 2.0,
        "Hazard backdrop ribbon center Y ({}) must match foreground action bar center Y ({})",
        ribbon_rect.center().y,
        action_bar_with_ribbon.center().y
    );
    let action_y_with_ribbon = action_bar_with_ribbon.top();
    let _ = h.find_text_center(tr("HELP NEEDED"), Some(ribbon_rect));
    assert!(
        h.last_repaint_delay <= Duration::from_millis(20),
        "0-3s support ribbon should animate smoothly"
    );

    // >3s Open ticket: ribbon gone, divider + compact card docked below live_room,
    // action bar stays at exact same Y (zero vertical jump), zero idle VSync spin.
    h.raid.mutate_state(|s| {
        s.support_tickets[0].created_local_ms = now - 5_000;
    });
    h.settle();
    h.run_frame(Vec::new());
    let hits = h.hit_rects();
    assert!(hits.red_glow_active);
    assert!(hits.support_ribbon_rect.is_none());
    let action_y_after = hits
        .support_action_bar_rect
        .expect("in-comp action bar rect after ribbon")
        .top();
    assert!(
        (action_y_after - action_y_with_ribbon).abs() <= 0.5,
        "Action bar Y jumped from {action_y_with_ribbon} to {action_y_after} when ribbon faded"
    );
    let _ = h.find_text_center(tr("Support"), None);
    let live_room = hits.live_room.expect("live_room rect");
    assert!(
        hits.support_cards
            .iter()
            .any(|r| r.top() >= live_room.bottom()),
        "Docked support card must sit below live_room ({})",
        live_room.bottom()
    );
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "Docked support card after 3s must stop VSync spinning, got {:?}",
        h.last_repaint_delay
    );

    // Once Claimed by Bob, bystander (Cara) immediately loses red glow & card.
    h.raid.mutate_state(|s| {
        s.support_tickets[0].state = SupportTicketState::Claimed {
            by_id: "bob".into(),
            by_name: "Bob".into(),
        };
    });
    h.settle();
    let hits = h.hit_rects();
    assert!(
        !hits.red_glow_active,
        "Bystander must stop seeing red glow once ticket is claimed"
    );
    assert!(hits.support_cards.is_empty());

    // Claimer (Bob) keeps red glow and sees "· Bob claimed".
    h.raid
        .mutate_state(|s| s.set_local_identity("bob", "Bob", [90, 180, 240]));
    h.settle();
    let hits = h.hit_rects();
    assert!(hits.red_glow_active);
    let _ = h.find_text_center(&tr("· {name} claimed").replace("{name}", "Bob"), None);
}

#[test]
fn anchored_danmaku_is_clickable_and_unanchored_stays_click_through() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let target = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(48_000),
        None,
        None,
        None,
    );
    h.raid.mutate_state(|s| {
        s.danmaku.push_back(bae_raid::DanmakuItem {
            id: "dm-plain".into(),
            channel: DanmakuChannel::Comp,
            sender_name: "Alice".into(),
            color: [90, 200, 140],
            text: "plain note".into(),
            anchor: None,
            comp_ae_id: Some(1),
            comp_path: Some(h.comp.clone()),
            created_ms: now - 1_500,
            duration_ms: 8_000,
            lane: 0,
        });
        s.danmaku.push_back(bae_raid::DanmakuItem {
            id: "dm-anchor".into(),
            channel: DanmakuChannel::Comp,
            sender_name: "Bob".into(),
            color: [240, 180, 90],
            text: "check here".into(),
            anchor: Some(target.clone()),
            comp_ae_id: Some(1),
            comp_path: Some(h.comp.clone()),
            created_ms: now - 1_400,
            duration_ms: 8_000,
            lane: 0,
        });
    });
    h.settle();
    let hits = h.hit_rects();
    assert_eq!(
        hits.danmaku_anchors.len(),
        1,
        "Only anchored danmaku may register a clickable hit rect"
    );

    let canvas_before = h.canvas_clicked_count;
    let plain_pos = h.find_text_center("plain note", None);
    assert!(!h.is_capturing_at(plain_pos));
    h.click(plain_pos);
    assert_eq!(
        h.canvas_clicked_count,
        canvas_before + 1,
        "Unanchored danmaku must stay click-through"
    );

    let anchor_pos = hits.danmaku_anchors[0].center();
    assert!(h.is_capturing_at(anchor_pos));
    h.click(anchor_pos);
    assert_eq!(
        h.canvas_clicked_count,
        canvas_before + 1,
        "Anchored danmaku click must not leak to canvas"
    );
    assert!(
        h.last_invocations.iter().any(|inv| {
            inv.id == bae_actions::ids::UI_GOTO
                && Anchor::from_json_value(&inv.params)
                    .is_some_and(|a| a.time_flicks == Some(48_000))
        }),
        "Clicking anchored danmaku must invoke UI_GOTO, got {:?}",
        h.last_invocations
    );
}

#[test]
fn triangulate_ear_clip_handles_closed_loop_duplicate_seam() {
    let closed_tri = [
        pos2(0.0, 0.0),
        pos2(100.0, 0.0),
        pos2(50.0, 80.0),
        pos2(0.0, 0.0),
    ];
    let tris = super::annotations::triangulate_ear_clip(&closed_tri);
    assert_eq!(tris.len(), 3, "closed 3-gon seam must produce 1 triangle");

    let closed_l = [
        pos2(0.0, 0.0),
        pos2(100.0, 0.0),
        pos2(100.0, 40.0),
        pos2(40.0, 40.0),
        pos2(40.0, 40.0),
        pos2(40.0, 100.0),
        pos2(0.0, 100.0),
        pos2(0.0, 0.0),
    ];
    let tris_l = super::annotations::triangulate_ear_clip(&closed_l);
    assert_eq!(
        tris_l.len(),
        12,
        "closed concave 6-gon with duplicate vertices must produce 4 triangles"
    );
}

#[test]
fn live_room_chip_marquee_sleeps_at_rest_and_animates_only_on_hover() {
    let mut h = OverlayHarness::new();
    h.comp = PrimPath::new("/comps/VeryLongCompositionName_Final_v03").unwrap();
    h.settle();
    h.run_frame(Vec::new());
    let hits = h.hit_rects();
    let chip_rect = hits.room_chip_rows[0][0];
    assert!(
        h.find_text_opt("…", Some(chip_rect)).is_some(),
        "Truncated long comp name must show ellipsis at rest"
    );
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "Truncated chip at rest must trigger zero repaint, got {:?}",
        h.last_repaint_delay
    );

    h.run_frame(vec![egui::Event::PointerMoved(chip_rect.center())]);
    h.run_frame(Vec::new());
    assert!(
        h.last_repaint_delay <= Duration::from_millis(20),
        "Hovered truncated chip must animate marquee via immediate repaint, got {:?}",
        h.last_repaint_delay
    );

    h.run_frame(vec![egui::Event::PointerMoved(pos2(900.0, 500.0))]);
    h.settle();
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "Unhovered chip must stop marquee repaint immediately, got {:?}",
        h.last_repaint_delay
    );
}

#[test]
fn solo_collab_toggle_switches_hud_mode_cleanly() {
    let mut h = OverlayHarness::with_connection(RaidConnectionState::Solo);
    h.settle();
    assert_eq!(viewer_hud_mode(&h.resources, false), ViewerHudMode::Off);
    assert!(!h.raid.effective_collab_active());
    assert!(h.hit_rects().hud_bar.is_none());

    // Opt in to solo collab mode: full 4-corner HUD activates with "1 online" and solo Claim works.
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        None,
        None,
        None,
    );
    h.raid.mutate_draft(|d| d.solo_collab_enabled = true);
    h.raid.mutate_state(|s| {
        s.support_tickets.push(SupportTicket {
            ticket_id: "solo-sup".into(),
            requester_id: s.local_client_id().to_owned(),
            requester_name: s.local_name().to_owned(),
            requester_color: s.local_color(),
            message: "Test solo flow".into(),
            anchor,
            created_local_ms: now - 5_000,
            state: SupportTicketState::Open,
        });
    });
    h.settle();
    assert!(h.raid.effective_collab_active());
    assert_eq!(viewer_hud_mode(&h.resources, false), ViewerHudMode::Full);
    let hits = h.hit_rects();
    let room = hits
        .live_room
        .expect("live room should render in solo collab mode");
    let _ = h.find_text_center(&tr("{n} online").replace("{n}", "1"), Some(room));
    assert!(hits.hud_bar.is_some());
    let _ = h.find_text_center(tr("Claim"), None);

    // Turning solo collab off returns cleanly to ViewerHudMode::Off with zero capture/repaint.
    h.raid.mutate_state(|s| s.support_tickets.clear());
    h.raid.mutate_draft(|d| d.solo_collab_enabled = false);
    h.settle();
    h.run_frame(Vec::new());
    assert!(!h.raid.effective_collab_active());
    assert_eq!(viewer_hud_mode(&h.resources, false), ViewerHudMode::Off);
    assert!(h.hit_rects().hud_bar.is_none());
    assert!(h.hit_rects().live_room.is_none());
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "Returning to default Solo mode must emit zero idle repaints, got {:?}",
        h.last_repaint_delay
    );
}

#[test]
fn ping_wheel_renders_eight_slices_and_cancels_at_center() {
    let mut h = OverlayHarness::new();
    h.prefs.radial_slices = (1..=8)
        .map(|i| bae_raid::WheelSlice {
            id: format!("s{i}"),
            label_zh: format!("标点{i}"),
            label_en: format!("Sig{i}"),
            color: [120, 180, 220],
        })
        .collect();
    let center = pos2(600.0, 360.0);
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([500.0, 300.0]),
        None,
        None,
    );
    h.raid.mutate_draft(|d| {
        d.ping_wheel = Some(PingWheelState {
            center,
            anchor,
            via_secondary: false,
            at_submenu_open: false,
        });
    });
    h.run_frame(vec![egui::Event::PointerButton {
        pos: center,
        button: PointerButton::Middle,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    for i in 1..=8 {
        let _ = h.find_text_center(&format!("Sig{i}"), None);
    }
    let _ = h.find_text_center("@", None);
    assert!(h.find_text_opt(tr("Drop pin"), None).is_none());
}

#[test]
fn ping_wheel_at_submenu_corridor_sends_mention_ping_without_misfiring_top_slice() {
    let mut h = OverlayHarness::new();
    h.raid.mutate_state(|s| {
        s.peers.insert(
            "peer-alice".into(),
            PeerRaidSnapshot {
                client_id: "peer-alice".into(),
                name: "Alice".into(),
                color: [90, 200, 140],
                status: None,
                ready_vote: None,
                plugins: None,
            },
        );
    });
    let center = pos2(600.0, 360.0);
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(12_000),
        Some([500.0, 300.0]),
        None,
        None,
    );
    h.raid.mutate_draft(|d| {
        d.ping_wheel = Some(PingWheelState {
            center,
            anchor: anchor.clone(),
            via_secondary: false,
            at_submenu_open: false,
        });
    });

    // Hover center `@` to open the online member strip above the wheel.
    h.run_frame(vec![
        egui::Event::PointerMoved(center),
        egui::Event::PointerButton {
            pos: center,
            button: PointerButton::Middle,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
    ]);
    assert!(
        h.raid
            .read_draft(|d| d.ping_wheel.as_ref().is_some_and(|w| w.at_submenu_open)),
        "Hovering center '@' must open the online member strip"
    );
    let alice_pos = h.find_text_center("@Alice", None);

    // Move straight up through the top wheel slice corridor: submenu must remain open.
    let mid_corridor = pos2(center.x, center.y - 60.0);
    h.run_frame(vec![egui::Event::PointerMoved(mid_corridor)]);
    assert!(
        h.raid
            .read_draft(|d| d.ping_wheel.as_ref().is_some_and(|w| w.at_submenu_open)),
        "Moving upward inside the '@' corridor must keep submenu open"
    );

    // Release over `@Alice` chip -> emits SendMentionPing (NOT SendPing).
    h.run_frame(vec![egui::Event::PointerMoved(alice_pos)]);
    h.run_frame(vec![egui::Event::PointerButton {
        pos: alice_pos,
        button: PointerButton::Middle,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    let actions = h.raid.drain_actions();
    assert!(
        actions.iter().any(|a| matches!(
            a,
            RaidUiAction::SendMentionPing {
                target_client_id,
                target_name,
                ..
            } if target_client_id == "peer-alice" && target_name == "Alice"
        )),
        "Releasing over @Alice must emit SendMentionPing, got {actions:?}"
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, RaidUiAction::SendPing { .. })),
        "Corridor sweep must not misfire outer wheel SendPing, got {actions:?}"
    );
}

#[test]
fn lasso_interior_click_opens_viewing_popup_and_blocks_canvas_click() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([300.0, 250.0]),
        None,
        None,
    );
    let pts = [
        [200.0_f32, 180.0],
        [400.0, 180.0],
        [400.0, 320.0],
        [200.0, 320.0],
    ];
    let rec = RaidRecord::new_freehand_region_in_round(
        anchor,
        &pts,
        "Circled sky",
        "Check banding",
        "alice",
        1,
        1,
        now,
    );
    let rec_id = rec.id.clone();
    h.raid.mutate_state(|s| s.records.push(rec));
    h.settle();

    // Hover strictly inside the polygon (far from #1 badge and 8px outline).
    let interior = h.mapping.to_screen([300.0, 250.0]);
    h.run_frame(vec![egui::Event::PointerMoved(interior)]);
    h.run_frame(Vec::new());
    let _ = h.find_text_center("Circled sky", None);
    let _ = h.find_text_center("Check banding", None);
    let _ = h.find_text_center("alice", None);
    assert!(
        h.is_capturing_at(interior),
        "Lasso interior must capture pointer so clicking opens edit/reply popup"
    );

    let canvas_before = h.canvas_clicked_count;
    h.click(interior);
    assert_eq!(
        h.canvas_clicked_count, canvas_before,
        "Clicking inside lasso interior must not leak through to canvas"
    );
    assert!(
        matches!(
            h.raid.read_draft(|d| d.pin_popup.clone()),
            Some(PinPopupState::Viewing { record_id, .. }) if record_id == rec_id
        ),
        "Clicking inside lasso interior must open PinPopupState::Viewing"
    );

    // Clicking inside the Viewing card keeps it open; clicking outside auto-closes it.
    let popup_rect = h.hit_rects().popup.expect("viewing popup rect");
    h.click(pos2(popup_rect.left() + 14.0, popup_rect.top() + 14.0));
    assert!(
        h.raid.read_draft(|d| d.pin_popup.is_some()),
        "Clicking inside Viewing popup must keep it open"
    );
    h.click(pos2(980.0, 520.0));
    assert!(
        h.raid.read_draft(|d| d.pin_popup.is_none()),
        "Clicking outside Viewing popup must auto-close it"
    );
}

#[test]
fn pending_creating_preview_and_cross_comp_red_glow_fade() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([320.0, 220.0]),
        None,
        None,
    );

    // Translucent pending preview for freehand lasso & pin renders cleanly.
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Creating {
            anchor: anchor.clone(),
            rect: Some([280.0, 180.0, 360.0, 260.0]),
            points: Some(vec![[280.0, 180.0], [360.0, 180.0], [320.0, 260.0]]),
            title: String::new(),
            body: String::new(),
            mentions: Vec::new(),
        });
    });
    h.settle();
    assert!(h.hit_rects().popup.is_some());

    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Creating {
            anchor: anchor.clone(),
            rect: None,
            points: None,
            title: String::new(),
            body: String::new(),
            mentions: Vec::new(),
        });
    });
    h.settle();
    assert!(h.hit_rects().popup.is_some());
    let _ = h.find_text_center(
        &format!("[V1 · {}]", tr("Pin #{n}").replace("{n}", "1")),
        None,
    );

    // Non-empty draft stays open when clicking outside; empty draft auto-closes cleanly.
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Creating {
            anchor: anchor.clone(),
            rect: None,
            points: None,
            title: "Keep me".into(),
            body: String::new(),
            mentions: Vec::new(),
        });
    });
    h.settle();
    h.click(pos2(980.0, 520.0));
    assert!(
        h.raid.read_draft(|d| d.pin_popup.is_some()),
        "Non-empty Creating draft must stay open when clicking outside"
    );
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Creating {
            anchor: anchor.clone(),
            rect: None,
            points: None,
            title: String::new(),
            body: String::new(),
            mentions: Vec::new(),
        });
    });
    h.settle();
    h.click(pos2(980.0, 520.0));
    assert!(
        h.raid.read_draft(|d| d.pin_popup.is_none()),
        "Empty Creating popup must auto-close when clicking outside"
    );

    // Ticket targeting another comp: active at 500ms, fading at 2900ms, inactive at 3600ms.
    let other_anchor = Anchor::from_stage_paths(
        &h.stage,
        PrimPath::new("/comps/other").unwrap(),
        None,
        None,
        Some(0),
        None,
        None,
        None,
    );
    h.raid.mutate_state(|s| {
        s.support_tickets.push(SupportTicket {
            ticket_id: "cross-sup".into(),
            requester_id: "alice".into(),
            requester_name: "Alice".into(),
            requester_color: [240, 120, 120],
            message: "Help on other comp".into(),
            anchor: other_anchor,
            created_local_ms: now - 500,
            state: SupportTicketState::Open,
        });
    });
    h.settle();
    assert!(h.hit_rects().red_glow_active);
    assert!(h.last_repaint_delay <= Duration::from_millis(20));

    h.raid.mutate_state(|s| {
        s.support_tickets[0].created_local_ms = now - 2_900;
    });
    h.run_frame(Vec::new());
    assert!(h.hit_rects().red_glow_active);
    assert!(h.last_repaint_delay <= Duration::from_millis(20));

    h.raid.mutate_state(|s| {
        s.support_tickets[0].created_local_ms = now - 3_600;
    });
    h.settle();
    h.run_frame(Vec::new());
    assert!(
        !h.hit_rects().red_glow_active,
        "Cross-comp red glow must fade completely away after 3.4s"
    );
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "Faded cross-comp red glow must emit zero idle repaints, got {:?}",
        h.last_repaint_delay
    );

    // Same ticket in target comp stays calmly active with zero idle repaint after 3.4s.
    h.raid.mutate_state(|s| {
        s.support_tickets[0].anchor = anchor;
    });
    h.settle();
    h.run_frame(Vec::new());
    assert!(h.hit_rects().red_glow_active);
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "In-comp calm red glow must emit zero idle repaints after 3s, got {:?}",
        h.last_repaint_delay
    );
}

#[test]
fn pin_popup_viewing_shrinks_tightly_to_content_without_vertical_void() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([260.0, 220.0]),
        None,
        None,
    );
    let rec = RaidRecord::new_pin_in_round(anchor, "1111", "", "Alice", 1, 4, now);
    let rec_id = rec.id.clone();
    h.raid.mutate_state(|s| {
        s.set_local_identity("local-1", "Alice", [90, 200, 140]);
        s.records.push(rec);
    });
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Viewing {
            record_id: rec_id.clone(),
            reply_draft: String::new(),
            reply_mentions: Vec::new(),
            closing_since_ms: None,
        });
    });

    h.settle();
    h.run_frame(Vec::new());
    let popup_rect = h.hit_rects().popup.expect("viewing popup rect");
    assert!(
        popup_rect.height() < 280.0,
        "Viewing popup must shrink tightly to content instead of inflating to 340*ps (~425px), got {}",
        popup_rect.height()
    );
    let mention_pos = h.find_text_center(tr("@Mention"), Some(popup_rect));
    let reply_pos = h.find_text_center(tr("Reply"), Some(popup_rect));
    assert!(
        reply_pos.y > mention_pos.y && (reply_pos.y - mention_pos.y) < 48.0,
        "Reply row ({}) must sit directly beneath @Mention row ({}) without a vertical void",
        reply_pos.y,
        mention_pos.y
    );
    assert!(
        (popup_rect.bottom() - reply_pos.y) < 36.0,
        "Viewing popup bottom ({}) must hug the reply row ({}) without trailing blank space",
        popup_rect.bottom(),
        reply_pos.y
    );
    assert!(
        h.last_repaint_delay > Duration::from_secs(60),
        "Settled Viewing popup must emit zero idle repaints, got {:?}",
        h.last_repaint_delay
    );

    // Submitting a reply via the new Reply pill emits UpsertRecord and clears the draft.
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Viewing {
            record_id: rec_id.clone(),
            reply_draft: "Got it".into(),
            reply_mentions: Vec::new(),
            closing_since_ms: None,
        });
    });
    h.settle();
    let popup_rect = h.hit_rects().popup.expect("viewing popup rect with draft");
    let reply_pos = h.find_text_center(tr("Reply"), Some(popup_rect));
    h.click(reply_pos);
    let actions = h.raid.drain_actions();
    assert!(
        actions.iter().any(|a| matches!(
            a,
            RaidUiAction::UpsertRecord(r) if r.replies.iter().any(|rep| rep.body == "Got it")
        )),
        "Clicking Reply must emit UpsertRecord with reply body 'Got it', got {actions:?}"
    );
    assert!(
        matches!(
            h.raid.read_draft(|d| d.pin_popup.clone()),
            Some(PinPopupState::Viewing { reply_draft, .. }) if reply_draft.is_empty()
        ),
        "Submitting a reply must clear reply_draft"
    );
}

#[test]
fn annotation_opacity_setting_dims_pins_and_lassos() {
    use crate::common::{PIN_COLOR, REGION_COLOR};

    fn color_matches_rgb(c: Color32, target: Color32) -> bool {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        a > 0
            && r.abs_diff(target.r()) <= 4
            && g.abs_diff(target.g()) <= 4
            && b.abs_diff(target.b()) <= 4
    }

    fn max_pin_and_lasso_alpha(shapes: &[egui::epaint::ClippedShape]) -> (u8, u8) {
        fn walk(shape: &Shape, pin_a: &mut u8, lasso_a: &mut u8) {
            match shape {
                Shape::Circle(c) if color_matches_rgb(c.fill, PIN_COLOR) => {
                    *pin_a = (*pin_a).max(c.fill.a());
                }
                Shape::Path(p) if p.closed => {
                    if let egui::epaint::ColorMode::Solid(c) = p.stroke.color
                        && color_matches_rgb(c, REGION_COLOR)
                    {
                        *lasso_a = (*lasso_a).max(c.a());
                    }
                }
                Shape::Vec(items) => {
                    for s in items {
                        walk(s, pin_a, lasso_a);
                    }
                }
                _ => {}
            }
        }
        let mut pin_a = 0;
        let mut lasso_a = 0;
        for cs in shapes {
            walk(&cs.shape, &mut pin_a, &mut lasso_a);
        }
        (pin_a, lasso_a)
    }

    let mut h = OverlayHarness::new();
    let now = now_ms();
    let pin_anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([220.0, 200.0]),
        None,
        None,
    );
    let lasso_anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([460.0, 260.0]),
        None,
        None,
    );
    let pin = RaidRecord::new_pin_in_round(pin_anchor, "Pin A", "", "alice", 1, 1, now);
    let pts = [
        [380.0_f32, 200.0],
        [540.0, 200.0],
        [540.0, 320.0],
        [380.0, 320.0],
    ];
    let lasso = RaidRecord::new_freehand_region_in_round(
        lasso_anchor,
        &pts,
        "Lasso A",
        "",
        "alice",
        2,
        1,
        now,
    );
    h.raid.mutate_state(|s| {
        s.records.push(pin);
        s.records.push(lasso);
    });

    h.prefs.annotation_opacity = 1.0;
    h.settle();
    let (pin_full, lasso_full) = max_pin_and_lasso_alpha(&h.last_shapes);
    assert_eq!(pin_full, 255, "pin alpha at opacity 1.0 must be 255");
    assert_eq!(lasso_full, 255, "lasso alpha at opacity 1.0 must be 255");

    h.prefs.annotation_opacity = 0.25;
    h.settle();
    let (pin_dim, lasso_dim) = max_pin_and_lasso_alpha(&h.last_shapes);
    assert!(
        (58..=70).contains(&pin_dim),
        "pin alpha at opacity 0.25 should be ~64 (58..=70), got {pin_dim}"
    );
    assert!(
        (58..=70).contains(&lasso_dim),
        "lasso alpha at opacity 0.25 should be ~64 (58..=70), got {lasso_dim}"
    );

    h.raid.mutate_draft(|d| d.hud_settings_menu_open = true);
    h.settle();
    let settings_menu = h
        .hit_rects()
        .hud_settings_menu
        .expect("settings menu rect should exist");
    let _ = h.find_text_center(tr("Pin & lasso opacity"), Some(settings_menu));
    let _ = h.find_text_center("25%", Some(settings_menu));
}

#[test]
fn collaborators_panel_three_tabs_and_party_alignment() {
    let mut h = OverlayHarness::new();
    let comp_a = h.comp.clone();
    let comp_b = PrimPath::new("/comps/shot_b").unwrap();
    let now = now_ms();
    let pin_a = RaidRecord::new_pin_in_round(
        Anchor::from_stage_paths(
            &h.stage,
            comp_a.clone(),
            None,
            None,
            Some(0),
            Some([100.0, 100.0]),
            None,
            None,
        ),
        "Fix edge A",
        "",
        "Zihua",
        1,
        1,
        now,
    );
    let pin_b = RaidRecord::new_pin_in_round(
        Anchor::from_stage_paths(
            &h.stage,
            comp_b.clone(),
            None,
            None,
            Some(0),
            Some([120.0, 120.0]),
            None,
            None,
        ),
        "Fix edge B",
        "",
        "Alice",
        1,
        1,
        now,
    );
    h.raid.mutate_state(|s| {
        s.set_local_identity("local-1", "Zihua", [90, 200, 140]);
        s.records.push(pin_a);
        s.records.push(pin_b);
    });
    h.raid.mutate_draft(|d| d.active_comp_hint = Some(comp_a));

    let entries = vec![crate::CollaboratorEntry {
        id: "peer-1".into(),
        name: "Alice".into(),
        color: Color32::from_rgb(220, 110, 110),
        location: "shot_b".into(),
        following: false,
        is_agent: false,
    }];

    let render_panel = |h: &mut OverlayHarness| {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 600.0))),
            focused: true,
            ..Default::default()
        };
        let stage = &h.stage;
        let author = &h.author;
        let panel = &h.panel;
        let resources = &h.resources;
        let raid = &h.raid;
        let mut output = h.ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut requests = PanelRequests::default();
                let mut cx =
                    PanelContext::new(panel, "Raid", stage, author, resources, &mut requests);
                crate::tabs::collaborators_panel_ui(
                    ui,
                    &mut cx,
                    raid,
                    &entries,
                    bae_ui::presence::MemberMenu::Hidden,
                    &mut |_, _| {},
                    &mut |_, _| {},
                );
            });
        });
        output.textures_delta.clear();
        h.last_shapes = output.shapes;
    };

    // Tab 0 (Annotations): shows unified tabs, active comp expanded, non-active collapsed,
    // and no heavy Project stage / Force advance clutter.
    h.raid.set_active_tab(0);
    render_panel(&mut h);
    let _ = h.find_text_center(tr("Annotations"), None);
    let _ = h.find_text_center(tr("Party"), None);
    let _ = h.find_text_center(tr("Chat"), None);
    assert!(h.find_text_opt(tr("Project stage"), None).is_none());
    assert!(h.find_text_opt(tr("Force advance"), None).is_none());
    let _ = h.find_text_center("Fix edge A", None);
    assert!(
        h.find_text_opt("Fix edge B", None).is_none(),
        "Non-active comp annotation group must start collapsed by default"
    );

    // Tab 1 (Party): self and peer status badges align to the same right edge.
    h.raid.set_active_tab(1);
    render_panel(&mut h);
    let _ = h.find_text_center(tr("Ready check"), None);
    let mut badge_right_xs = Vec::new();
    let label = crate::i18n::status_tag_label("auto_adjusting");
    fn collect_rights(shape: &Shape, needle: &str, out: &mut Vec<f32>) {
        match shape {
            Shape::Text(t) if t.galley.job.text == needle => {
                out.push(t.visual_bounding_rect().right());
            }
            Shape::Vec(items) => {
                for s in items {
                    collect_rights(s, needle, out);
                }
            }
            _ => {}
        }
    }
    for cs in &h.last_shapes {
        collect_rights(&cs.shape, &label, &mut badge_right_xs);
    }
    assert_eq!(
        badge_right_xs.len(),
        2,
        "expected status badge on both self and peer rows, got {badge_right_xs:?}"
    );
    assert!(
        (badge_right_xs[0] - badge_right_xs[1]).abs() <= 1.0,
        "self and peer status badges must align vertically, got {badge_right_xs:?}"
    );
}

#[test]
fn reminders_delete_single_and_clear_all_without_overlapping_jump() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor {
        comp_ae_id: Some(1),
        comp_path: h.comp.clone(),
        layer_ae_id: None,
        layer_path: None,
        property: None,
        time_flicks: Some(12_000),
        viewport_pos: Some([120.0, 140.0]),
        zoom: None,
        follow_peer: None,
    };
    let mut r1 = RaidRecord::new_pin_in_round(
        anchor.clone(),
        "First rem",
        "Body 1",
        "Alice",
        1,
        1,
        now - 5_000,
    );
    r1.add_mention(bae_raid::RecordMention {
        client_id: "local-1".into(),
        name: "Zihua".into(),
        by: "Alice".into(),
        ts_ms: now - 5_000,
    });
    let mut r2 =
        RaidRecord::new_pin_in_round(anchor, "Second rem", "Body 2", "Bob", 1, 2, now - 2_000);
    r2.add_mention(bae_raid::RecordMention {
        client_id: "local-1".into(),
        name: "Zihua".into(),
        by: "Bob".into(),
        ts_ms: now - 2_000,
    });
    h.raid.mutate_state(|s| {
        s.set_local_identity("local-1", "Zihua", [86, 166, 245]);
        let _ = s.set_records(vec![r1, r2]);
    });
    h.settle();
    assert_eq!(h.raid.read_state(|s| s.unread_reminder_count()), 2);

    let rem_btn = h.hit_rects().reminders_btn.expect("reminders btn");
    h.click(rem_btn.center());
    let pop = h.hit_rects().reminders_popover.expect("reminders popover");
    assert_eq!(h.hit_rects().reminder_del_rects.len(), 2);
    let _ = h.find_text_center("First rem", Some(pop));
    let _ = h.find_text_center("Second rem", Some(pop));

    // Delete newest ("Second rem") via its × button without triggering UI_GOTO or closing popover.
    let del_pt = h.hit_rects().reminder_del_rects[0].1.center();
    h.last_invocations.clear();
    h.click(del_pt);
    assert!(
        h.last_invocations.is_empty(),
        "clicking reminder delete must not trigger jump: {:?}",
        h.last_invocations
    );
    assert!(h.raid.read_draft(|d| d.hud_reminders_open));
    assert_eq!(h.raid.read_state(|s| s.unread_reminder_count()), 1);
    let pop = h
        .hit_rects()
        .reminders_popover
        .expect("popover remains open");
    assert!(h.find_text_opt("Second rem", Some(pop)).is_none());
    let _ = h.find_text_center("First rem", Some(pop));

    // Clear all empties the popover and drops unread count to zero.
    let clear_pos = h.find_text_center(tr("Clear all"), Some(pop));
    h.click(clear_pos);
    assert_eq!(h.raid.read_state(|s| s.unread_reminder_count()), 0);
    assert!(h.raid.read_state(|s| s.reminders_for_local().is_empty()));
    let pop = h
        .hit_rects()
        .reminders_popover
        .expect("popover stays open after clear all");
    let _ = h.find_text_center(tr("No @ mentions yet"), Some(pop));
}

#[test]
fn active_comp_missing_plugin_pill_left_of_reminders_and_mutually_exclusive() {
    let mut h = OverlayHarness::new();
    let other_comp = PrimPath::new("/comps/other").unwrap();
    let clean_comp = PrimPath::new("/comps/clean").unwrap();
    let mk_anchor = |path: &PrimPath, ae_id: Option<i32>| Anchor {
        comp_ae_id: ae_id,
        comp_path: path.clone(),
        layer_ae_id: None,
        layer_path: None,
        property: None,
        time_flicks: None,
        viewport_pos: None,
        zoom: None,
        follow_peer: None,
    };
    h.raid.mutate_state(|s| {
        s.set_plugin_report(bae_raid::MissingPluginReport {
            required_missing: vec![
                bae_raid::RequiredMissingPlugin {
                    id: "fx.glow".into(),
                    display_name: "Glow Pro".into(),
                    kind: bae_raid::PluginKind::Aex,
                    expected_version: Some("2.1.0".into()),
                    used_in_comps: vec![h.comp.clone()],
                    first_anchor: mk_anchor(&h.comp, Some(1)),
                    installed_by_peers: vec!["Alice".into()],
                    download_hint: Some("https://example.invalid/glow".into()),
                    recommended_version: None,
                },
                bae_raid::RequiredMissingPlugin {
                    id: "fx.other".into(),
                    display_name: "Other Comp FX".into(),
                    kind: bae_raid::PluginKind::Aex,
                    expected_version: None,
                    used_in_comps: vec![other_comp.clone()],
                    first_anchor: mk_anchor(&other_comp, Some(2)),
                    installed_by_peers: Vec::new(),
                    download_hint: None,
                    recommended_version: None,
                },
            ],
            peer_only: Vec::new(),
        });
    });
    h.settle();

    let rem_btn = h.hit_rects().reminders_btn.expect("reminders btn");
    let miss_btn = h
        .hit_rects()
        .missing_plugins_btn
        .expect("missing plugins pill should appear for active comp");
    assert!(
        miss_btn.right() < rem_btn.left(),
        "missing plugins pill ({miss_btn:?}) must sit to the left of Reminders ({rem_btn:?})"
    );
    let _ = h.find_text_center(
        &tr("Missing {n} plugin(s)").replace("{n}", "1"),
        Some(miss_btn),
    );

    // Clicking pill opens popover, blocks canvas clicks, and shows ONLY active comp's plugin.
    let canvas_before = h.canvas_clicked_count;
    h.click(miss_btn.center());
    assert_eq!(h.canvas_clicked_count, canvas_before);
    let pop = h
        .hit_rects()
        .missing_plugins_popover
        .expect("missing plugins popover");
    assert!(h.is_capturing_at(pop.center()));
    let _ = h.find_text_center("Glow Pro", Some(pop));
    let _ = h.find_text_center(
        &tr("Expected version: {v}").replace("{v}", "2.1.0"),
        Some(pop),
    );
    let _ = h.find_text_center("https://example.invalid/glow", Some(pop));
    let _ = h.find_text_center(tr("Copy hint"), Some(pop));
    assert!(h.find_text_opt("Other Comp FX", Some(pop)).is_none());

    // Mutual exclusion with Reminders popover.
    let rem_btn = h.hit_rects().reminders_btn.expect("reminders btn");
    h.click(rem_btn.center());
    assert!(h.raid.read_draft(|d| d.hud_reminders_open));
    assert!(!h.raid.read_draft(|d| d.hud_missing_plugins_open));

    let miss_btn = h.hit_rects().missing_plugins_btn.expect("missing btn");
    h.click(miss_btn.center());
    assert!(h.raid.read_draft(|d| d.hud_missing_plugins_open));
    assert!(!h.raid.read_draft(|d| d.hud_reminders_open));

    // Locked HUD keeps the missing-plugin pill positioned left of the Reminders pill (no overlap).
    h.prefs.hud_locked = true;
    h.settle();
    let rem_lbl = h.find_text_center(tr("Reminders"), None);
    let miss_lbl = h.find_text_center(&tr("Missing {n} plugin(s)").replace("{n}", "1"), None);
    assert!(
        miss_lbl.x < rem_lbl.x - 40.0,
        "locked missing-plugin pill ({miss_lbl:?}) must stay left of Reminders ({rem_lbl:?})"
    );
    h.prefs.hud_locked = false;

    // Switching to a clean comp hides pill completely and closes popover.
    h.comp = clean_comp;
    h.comp_ae_id = Some(3);
    h.settle();
    assert!(h.hit_rects().missing_plugins_btn.is_none());
    assert!(h.hit_rects().missing_plugins_popover.is_none());
    assert!(!h.raid.read_draft(|d| d.hud_missing_plugins_open));
}

#[test]
fn archived_annotation_vanishes_even_when_spotlighted_or_in_archived_round() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor {
        comp_ae_id: Some(1),
        comp_path: h.comp.clone(),
        layer_ae_id: None,
        layer_path: None,
        property: None,
        time_flicks: Some(0),
        viewport_pos: Some([200.0, 180.0]),
        zoom: None,
        follow_peer: None,
    };
    let mut pin = RaidRecord::new_pin_in_round(anchor, "Spot pin", "body", "Alice", 1, 1, now);
    let mut round = RaidRecord::new_round_record(Some(1), h.comp.clone(), 1, "V1", "Alice", now);
    round.archive_round("Alice", now);
    let pin_id = pin.id.clone();

    h.raid.mutate_state(|s| {
        let _ = s.set_records(vec![pin.clone(), round.clone()]);
    });
    h.raid.mutate_draft(|d| {
        d.spotlight_record = Some((pin_id.clone(), now + 10_000));
        d.pin_popup = Some(PinPopupState::Viewing {
            record_id: pin_id.clone(),
            reply_draft: String::new(),
            reply_mentions: Vec::new(),
            closing_since_ms: None,
        });
    });
    h.settle();
    assert_eq!(h.hit_rects().pins.len(), 1);
    assert!(h.hit_rects().popup.is_some());

    // Soft-delete the pin while spotlighted and viewing archived round -> vanishes completely.
    pin.transition_state(RecordState::Archived, "Zihua", now + 100);
    h.raid.mutate_state(|s| {
        let _ = s.set_records(vec![pin, round]);
    });
    h.settle();
    assert!(h.hit_rects().pins.is_empty());
    assert!(h.hit_rects().popup.is_none());
    assert!(h.raid.read_draft(|d| d.pin_popup.is_none()));
}

#[test]
fn annotations_tab_plugin_checkup_bottom_collapsed_and_delete_rules() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let other_comp = PrimPath::new("/comps/other").unwrap();
    let mk_anchor = |path: &PrimPath, ae_id: Option<i32>| Anchor {
        comp_ae_id: ae_id,
        comp_path: path.clone(),
        layer_ae_id: None,
        layer_path: None,
        property: None,
        time_flicks: Some(0),
        viewport_pos: Some([120.0, 120.0]),
        zoom: None,
        follow_peer: None,
    };
    let local_pin = RaidRecord::new_pin_in_round(
        mk_anchor(&h.comp, Some(1)),
        "Local note",
        "",
        "Zihua",
        1,
        1,
        now,
    );
    let peer_open_pin = RaidRecord::new_pin_in_round(
        mk_anchor(&h.comp, Some(1)),
        "Peer open",
        "",
        "Alice",
        1,
        2,
        now,
    );
    let mut peer_resolved_pin = RaidRecord::new_pin_in_round(
        mk_anchor(&h.comp, Some(1)),
        "Peer done",
        "",
        "Alice",
        1,
        3,
        now,
    );
    peer_resolved_pin.transition_state(RecordState::Resolved, "Zihua", now);
    let local_id = local_pin.id.clone();
    let peer_open_id = peer_open_pin.id.clone();
    let peer_resolved_id = peer_resolved_pin.id.clone();

    h.raid.mutate_state(|s| {
        s.set_local_identity("local-1", "Zihua", [86, 166, 245]);
        let _ = s.set_records(vec![local_pin, peer_open_pin, peer_resolved_pin]);
        s.set_plugin_report(bae_raid::MissingPluginReport {
            required_missing: vec![bae_raid::RequiredMissingPlugin {
                id: "fx.glow".into(),
                display_name: "Glow Pro".into(),
                kind: bae_raid::PluginKind::Aex,
                expected_version: Some("3.0.0".into()),
                used_in_comps: vec![h.comp.clone(), other_comp],
                first_anchor: mk_anchor(&h.comp, Some(1)),
                installed_by_peers: vec!["Alice".into()],
                download_hint: Some("https://example.invalid/glow".into()),
                recommended_version: None,
            }],
            peer_only: Vec::new(),
        });
    });
    h.raid.mutate_draft(|d| {
        d.active_comp_hint = Some(h.comp.clone());
        d.board_filter = crate::resource::BoardFilter::All;
    });
    h.raid.set_active_tab(0);

    let panel_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 720.0));
    let render_panel = |h: &mut OverlayHarness, events: Vec<egui::Event>| {
        let raw = egui::RawInput {
            screen_rect: Some(panel_rect),
            focused: true,
            events,
            ..Default::default()
        };
        let stage = &h.stage;
        let author = &h.author;
        let panel = &h.panel;
        let resources = &h.resources;
        let raid = &h.raid;
        let mut output = h.ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut requests = PanelRequests::default();
                let mut cx =
                    PanelContext::new(panel, "Raid", stage, author, resources, &mut requests);
                crate::tabs::collaborators_panel_ui(
                    ui,
                    &mut cx,
                    raid,
                    &[],
                    bae_ui::presence::MemberMenu::Hidden,
                    &mut |_, _| {},
                    &mut |_, _| {},
                );
            });
        });
        output.textures_delta.clear();
        h.last_shapes = output.shapes;
    };
    let click_panel = |h: &mut OverlayHarness, pos: Pos2| {
        render_panel(h, vec![egui::Event::PointerMoved(pos)]);
        render_panel(
            h,
            vec![egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
        );
        render_panel(
            h,
            vec![egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        render_panel(h, Vec::new());
    };
    let collect_texts = |h: &OverlayHarness, needle: &str| -> Vec<Rect> {
        fn walk(shape: &Shape, needle: &str, out: &mut Vec<Rect>) {
            match shape {
                Shape::Text(t) if t.galley.job.text == needle => {
                    out.push(t.visual_bounding_rect());
                }
                Shape::Vec(items) => {
                    for s in items {
                        walk(s, needle, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for cs in &h.last_shapes {
            walk(&cs.shape, needle, &mut out);
        }
        out.sort_by(|a, b| a.top().total_cmp(&b.top()));
        out
    };

    render_panel(&mut h, Vec::new());
    let local_pos = h.find_text_center("Local note", None);
    let checkup_hdr = tr("Plugin checkup · {n} missing").replace("{n}", "1");
    let checkup_pos = h.find_text_center(&checkup_hdr, None);
    assert!(
        checkup_pos.y > local_pos.y,
        "plugin checkup ({checkup_pos:?}) must sit below annotation cards ({local_pos:?})"
    );
    assert!(
        h.find_text_opt("Glow Pro", None).is_none(),
        "plugin checkup must start collapsed by default"
    );

    // Expanding plugin checkup reveals missing info without any `Used in:` comp list.
    click_panel(&mut h, checkup_pos);
    assert!(h.raid.read_draft(|d| d.plugin_checkup_expanded));
    let _ = h.find_text_center("Glow Pro", None);
    let _ = h.find_text_center(&tr("Expected version: {v}").replace("{v}", "3.0.0"), None);
    let _ = h.find_text_center("https://example.invalid/glow", None);
    assert!(
        h.find_text_opt(tr("Used in:"), None).is_none(),
        "expanded plugin checkup must omit `Used in:` composition list"
    );

    // Delete buttons exist on all 3 cards and align flush right near the panel edge.
    let del_rects = collect_texts(&h, tr("Delete"));
    assert_eq!(del_rects.len(), 3);
    assert!(
        del_rects[0].right() > 235.0,
        "annotation cards must fill available width with delete button on right, got {:?}",
        del_rects[0]
    );

    // 1. Local author's Open pin deletes immediately without confirmation.
    click_panel(&mut h, del_rects[0].center());
    let actions = h.raid.drain_actions();
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        RaidUiAction::UpsertRecord(rec) => {
            assert_eq!(rec.id, local_id);
            assert_eq!(rec.state, RecordState::Archived);
        }
        other => panic!("expected UpsertRecord, got {other:?}"),
    }

    // 2. Peer author's Open pin requires two-click Confirm?.
    let del_rects = collect_texts(&h, tr("Delete"));
    click_panel(&mut h, del_rects[1].center());
    assert!(h.raid.drain_actions().is_empty());
    assert_eq!(
        h.raid.read_draft(|d| d.pending_delete_record_id.clone()),
        Some(peer_open_id.clone())
    );
    let _ = h.find_text_center(tr("Confirm?"), None);

    // Clicking another record's title auto-clears pending confirmation.
    let other_title = h.find_text_center("Local note", None);
    click_panel(&mut h, other_title);
    assert!(h.raid.read_draft(|d| d.pending_delete_record_id.is_none()));

    // Re-arm and confirm peer open pin deletion.
    let del_rects = collect_texts(&h, tr("Delete"));
    click_panel(&mut h, del_rects[1].center());
    assert_eq!(
        h.raid.read_draft(|d| d.pending_delete_record_id.clone()),
        Some(peer_open_id.clone())
    );
    let confirm_pos = h.find_text_center(tr("Confirm?"), None);
    click_panel(&mut h, confirm_pos);
    let actions = h.raid.drain_actions();
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        RaidUiAction::UpsertRecord(rec) => {
            assert_eq!(rec.id, peer_open_id);
            assert_eq!(rec.state, RecordState::Archived);
        }
        other => panic!("expected UpsertRecord, got {other:?}"),
    }

    // 3. Peer author's Resolved pin deletes immediately without confirmation.
    let del_rects = collect_texts(&h, tr("Delete"));
    click_panel(&mut h, del_rects[2].center());
    let actions = h.raid.drain_actions();
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        RaidUiAction::UpsertRecord(rec) => {
            assert_eq!(rec.id, peer_resolved_id);
            assert_eq!(rec.state, RecordState::Archived);
        }
        other => panic!("expected UpsertRecord, got {other:?}"),
    }

    // 4. Archived round hides Delete buttons completely.
    let mut round = RaidRecord::new_round_record(Some(1), h.comp.clone(), 1, "V1", "Alice", now);
    round.archive_round("Alice", now);
    h.raid.mutate_state(|s| {
        s.records.push(round);
    });
    render_panel(&mut h, Vec::new());
    assert!(
        collect_texts(&h, tr("Delete")).is_empty(),
        "read-only archived round must not show delete buttons"
    );
}

#[test]
fn comp_danmaku_fade_out_skips_near_zero_ghost_and_hover_flash() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor {
        comp_ae_id: Some(1),
        comp_path: h.comp.clone(),
        layer_ae_id: None,
        layer_path: None,
        property: None,
        time_flicks: Some(0),
        viewport_pos: Some([100.0, 100.0]),
        zoom: None,
        follow_peer: None,
    };

    // Anchored bubble with 300ms remaining (fade_out < 0.25): visible, but no hit/hover flash.
    h.raid.mutate_state(|s| {
        s.danmaku.push_back(bae_raid::DanmakuItem {
            id: "dm-dying".into(),
            channel: DanmakuChannel::Comp,
            sender_name: "Alice".into(),
            color: [100, 180, 255],
            text: "Dying bubble".into(),
            anchor: Some(anchor.clone()),
            comp_ae_id: Some(1),
            comp_path: Some(h.comp.clone()),
            created_ms: now - 7_700,
            duration_ms: 8_000,
            lane: 0,
        });
    });
    h.settle();
    assert!(
        h.find_text_opt("Dying bubble", None).is_some(),
        "bubble at 300ms remaining should still render"
    );
    assert!(
        h.hit_rects().danmaku_anchors.is_empty(),
        "dying bubble (fade_out < 0.25) must disable hover/click capture so it cannot flash"
    );

    // Bubble with 50ms remaining (smoothstep fade <= 0.01): skipped cleanly with After timer.
    h.raid.mutate_state(|s| {
        s.danmaku.clear();
        s.danmaku.push_back(bae_raid::DanmakuItem {
            id: "dm-ghost".into(),
            channel: DanmakuChannel::Comp,
            sender_name: "Alice".into(),
            color: [100, 180, 255],
            text: "Ghost bubble".into(),
            anchor: Some(anchor),
            comp_ae_id: Some(1),
            comp_path: Some(h.comp.clone()),
            created_ms: now - 7_950,
            duration_ms: 8_000,
            lane: 0,
        });
    });
    h.settle();
    h.run_frame(Vec::new());
    assert!(
        h.find_text_opt("Ghost bubble", None).is_none(),
        "virtually invisible bubble (fade <= 0.01) must not emit ghost shapes"
    );
    assert!(
        h.last_repaint_delay > Duration::ZERO && h.last_repaint_delay <= Duration::from_millis(120),
        "invisible expiring bubble should schedule a single expiry wakeup, got {:?}",
        h.last_repaint_delay
    );

    // Brand-new bubble (age == 0, fade <= 0.01 during fade-in) must request Immediate repaint.
    h.raid.mutate_state(|s| {
        s.danmaku.clear();
        s.danmaku.push_back(bae_raid::DanmakuItem {
            id: "dm-fresh".into(),
            channel: DanmakuChannel::Comp,
            sender_name: "Alice".into(),
            color: [100, 180, 255],
            text: "Fresh bubble".into(),
            anchor: None,
            comp_ae_id: Some(1),
            comp_path: Some(h.comp.clone()),
            created_ms: now_ms(),
            duration_ms: 8_000,
            lane: 0,
        });
    });
    h.run_frame(Vec::new());
    assert_eq!(
        h.last_repaint_delay,
        Duration::ZERO,
        "brand-new comp danmaku at fade-in start must request Immediate repaint, not sleep until expiry"
    );
}

#[test]
fn chat_bar_escape_requests_immediate_repaint_and_keeps_danmaku_anchor_stable() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    h.raid.mutate_state(|s| {
        s.danmaku.push_back(bae_raid::DanmakuItem {
            id: "dm-stable".into(),
            channel: DanmakuChannel::Comp,
            sender_name: "Bob".into(),
            color: [120, 200, 140],
            text: "Stable anchor".into(),
            anchor: None,
            comp_ae_id: Some(1),
            comp_path: Some(h.comp.clone()),
            created_ms: now - 2_000,
            duration_ms: 8_000,
            lane: 0,
        });
    });
    h.raid.mutate_draft(|d| {
        d.hud_chat_open = true;
        d.hud_chat_focus = false;
    });
    h.settle();
    let y_open = h.find_text_center("Stable anchor", None).y;

    h.run_frame(vec![egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    let y_escape = h.find_text_center("Stable anchor", None).y;
    assert!(
        (y_open - y_escape).abs() <= 0.5,
        "comp danmaku jumped vertically on chat Escape: {y_open} -> {y_escape}"
    );
    assert_eq!(
        h.last_repaint_delay,
        Duration::ZERO,
        "closing chat bar via Escape must request immediate repaint for collapsed pill"
    );
}

#[test]
fn pin_popup_fade_out_preserves_geometry_and_single_opacity() {
    let mut h = OverlayHarness::new();
    let now = now_ms();
    let anchor = Anchor::from_stage_paths(
        &h.stage,
        h.comp.clone(),
        None,
        None,
        Some(0),
        Some([220.0, 560.0]),
        None,
        None,
    );
    let rec = RaidRecord::new_pin_in_round(anchor, "Fade check", "keep height", "alice", 1, 1, now);
    let rec_id = rec.id.clone();
    h.raid.mutate_state(|s| s.records.push(rec));
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Viewing {
            record_id: rec_id.clone(),
            reply_draft: String::new(),
            reply_mentions: Vec::new(),
            closing_since_ms: None,
        });
    });
    h.settle();
    let before_rect = h.hit_rects().popup.expect("viewing popup rect");

    let find_frame_rect_and_alpha = |shapes: &[egui::epaint::ClippedShape], target: Rect| {
        fn walk(shape: &Shape, target: Rect, out: &mut Option<(Rect, u8)>) {
            match shape {
                Shape::Rect(r)
                    if (r.rect.min - target.min).length() <= 2.0
                        && (r.rect.width() - target.width()).abs() <= 2.0 =>
                {
                    if out.is_none() || r.fill.a() > out.unwrap().1 {
                        *out = Some((r.rect, r.fill.a()));
                    }
                }
                Shape::Vec(items) => {
                    for s in items {
                        walk(s, target, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = None;
        for cs in shapes {
            walk(&cs.shape, target, &mut out);
        }
        out
    };

    // Start fade midway (~225ms into 450ms fade => smoothstep(0.5) = 0.5).
    h.raid.mutate_draft(|d| {
        d.pin_popup = Some(PinPopupState::Viewing {
            record_id: rec_id.clone(),
            reply_draft: String::new(),
            reply_mentions: Vec::new(),
            closing_since_ms: Some(now - 225),
        });
    });
    h.run_frame(Vec::new());
    h.run_frame(Vec::new());
    assert!(
        h.hit_rects().popup.is_none(),
        "fading popup must be click-through immediately"
    );
    let (fade_rect, fade_fill_a) = find_frame_rect_and_alpha(&h.last_shapes, before_rect)
        .expect("fading popup frame should still render at original origin");
    assert!(
        (fade_rect.height() - before_rect.height()).abs() <= 1.0
            && (fade_rect.min.y - before_rect.min.y).abs() <= 1.0,
        "fading popup collapsed or jumped: before={before_rect:?} fade={fade_rect:?}"
    );
    // Single-pass opacity around 0.5 yields ~118 alpha on glass fill (236 * 0.5),
    // whereas double-multiplied alpha (236 * 0.25) would drop to ~59.
    assert!(
        (95..=145).contains(&fade_fill_a),
        "expected uniform single-pass fade alpha near ~118, got {fade_fill_a}"
    );
}

#[test]
fn party_tab_member_menu_renders_and_invokes_owner_only_for_non_agents() {
    use bae_ui::presence::MemberMenu;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static REMOVED_COUNT: AtomicUsize = AtomicUsize::new(0);
    REMOVED_COUNT.store(0, Ordering::SeqCst);

    let mut h = OverlayHarness::new();
    h.raid.mutate_state(|s| {
        s.set_local_identity("local-1", "Owner", [90, 200, 140]);
    });
    h.raid.set_active_tab(1);

    let entries = vec![
        crate::CollaboratorEntry {
            id: "peer-1".into(),
            name: "Alice".into(),
            color: Color32::from_rgb(220, 110, 110),
            location: "MainComp".into(),
            following: false,
            is_agent: false,
        },
        crate::CollaboratorEntry {
            id: "agent-1".into(),
            name: "Helper".into(),
            color: Color32::from_rgb(110, 160, 220),
            location: "MainComp".into(),
            following: false,
            is_agent: true,
        },
    ];

    let jumped = std::cell::Cell::new(0usize);
    let render_panel = |h: &mut OverlayHarness, menu: MemberMenu, events: Vec<egui::Event>| {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 600.0))),
            focused: true,
            events,
            ..Default::default()
        };
        let stage = &h.stage;
        let author = &h.author;
        let panel = &h.panel;
        let resources = &h.resources;
        let raid = &h.raid;
        let mut output = h.ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let mut requests = PanelRequests::default();
                let mut cx =
                    PanelContext::new(panel, "Raid", stage, author, resources, &mut requests);
                crate::tabs::collaborators_panel_ui(
                    ui,
                    &mut cx,
                    raid,
                    &entries,
                    menu,
                    &mut |_, _| jumped.set(jumped.get() + 1),
                    &mut |_, _| {},
                );
            });
        });
        output.textures_delta.clear();
        h.last_shapes = output.shapes;
    };

    let count_more_glyphs = |shapes: &[egui::epaint::ClippedShape]| -> Vec<Pos2> {
        fn walk(shape: &Shape, out: &mut Vec<Pos2>) {
            match shape {
                Shape::Text(t) if t.galley.job.text == "•••" => {
                    out.push(t.visual_bounding_rect().center());
                }
                Shape::Vec(items) => {
                    for s in items {
                        walk(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for cs in shapes {
            walk(&cs.shape, &mut out);
        }
        out
    };

    let click_panel = |h: &mut OverlayHarness, menu: MemberMenu, pos: Pos2| {
        render_panel(h, menu, vec![egui::Event::PointerMoved(pos)]);
        render_panel(
            h,
            menu,
            vec![egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
        );
        render_panel(
            h,
            menu,
            vec![egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        render_panel(h, menu, Vec::new());
    };

    // 1. Hidden menu: no `•••` button rendered on any row.
    render_panel(&mut h, MemberMenu::Hidden, Vec::new());
    assert!(
        count_more_glyphs(&h.last_shapes).is_empty(),
        "member menu glyph must stay hidden when MemberMenu::Hidden"
    );

    // 2. Owner menu: rendered ONLY on the non-agent peer row (never on self or agent),
    //    and clicking `•••` -> `Remove...` invokes the owner callback without jumping.
    let owner = MemberMenu::Owner(|_, id| {
        assert_eq!(id, "peer-1");
        REMOVED_COUNT.fetch_add(1, Ordering::SeqCst);
    });
    render_panel(&mut h, owner, Vec::new());
    let glyphs = count_more_glyphs(&h.last_shapes);
    assert_eq!(
        glyphs.len(),
        1,
        "expected exactly one `•••` menu button for the single non-agent peer, got {glyphs:?}"
    );

    click_panel(&mut h, owner, glyphs[0]);
    assert_eq!(jumped.get(), 0, "clicking `•••` must not trigger row jump");
    let remove_pos = h.find_text_center(tr("Remove..."), None);
    click_panel(&mut h, owner, remove_pos);
    assert_eq!(
        REMOVED_COUNT.load(Ordering::SeqCst),
        1,
        "clicking Remove... must invoke the owner member-removal callback"
    );

    // 3. Folder menu: shows folder-permissions hint and never Remove...
    render_panel(&mut h, MemberMenu::Folder, Vec::new());
    let folder_glyphs = count_more_glyphs(&h.last_shapes);
    assert_eq!(folder_glyphs.len(), 1);
    click_panel(&mut h, MemberMenu::Folder, folder_glyphs[0]);
    assert!(h.find_text_opt(tr("Remove..."), None).is_none());
    let _ = h.find_text_center(
        tr("To remove this person, revoke their folder permissions."),
        None,
    );
}
