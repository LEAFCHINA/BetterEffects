//! BAE Raid UI: collaborator panel tabs, viewer HUD & overlays, timeline pulses,
//! toolbar badge, and optional procedural audio chimes.

pub mod chime;
pub(crate) mod common;
pub mod faces;
pub mod i18n;
pub mod resource;
pub mod tabs;
pub mod timeline;
pub mod viewer;

pub use chime::{ChimeKind, play_chime};
pub use faces::paint_faces_badge;
pub use i18n::{ZH, register_i18n, status_tag_label};
pub use resource::{
    BUILTIN_TAB_COUNT, CollaboratorEntry, HudChatScope, MAX_FREEHAND_POINTS, PinPopupState,
    PingWheelState, PluginHintDraft, RaidDraft, RaidTab, RaidUi, RaidUiAction, RegionDragState,
    ViewMapping,
};
pub use tabs::{FOLLOW_BUTTON_TEST, collaborators_panel_ui};
pub use timeline::timeline_overlay;
pub use viewer::{
    ViewerHudMode, handle_escape, is_hud_visible, is_ping_wheel_active,
    is_viewer_overlay_capturing, set_viewer_axes_inset, viewer_hud_mode, viewer_overlay,
    wants_escape,
};

#[cfg(test)]
mod tests {
    use super::*;
    use bae_model::PrimPath;
    use bae_raid::{Anchor, ProjectStage, RaidState, StatusSlot};
    use egui::pos2;

    struct DummyTab;

    impl RaidTab for DummyTab {
        fn id(&self) -> &'static str {
            "dummy"
        }

        fn title(&self) -> String {
            "Dummy".to_owned()
        }

        fn badge(&self, state: &RaidState) -> usize {
            state.unread_comms
        }

        fn ui(&mut self, _ui: &mut egui::Ui, _cx: &mut bae_ui::PanelContext<'_>, raid: &RaidUi) {
            raid.push_action(RaidUiAction::OpenBoardTab);
        }
    }

    #[test]
    fn view_mapping_roundtrips_with_non_unit_scale_and_aspect() {
        let mapping = ViewMapping {
            origin: pos2(120.5, 48.25),
            scale: 1.5,
            aspect: 1.333_333_4,
        };
        for comp in [[0.0, 0.0], [640.0, 360.0], [1920.0, 1080.0], [-50.5, 25.25]] {
            let screen = mapping.to_screen(comp);
            let back = mapping.to_comp(screen);
            assert!(
                (back[0] - comp[0]).abs() < 1e-3 && (back[1] - comp[1]).abs() < 1e-3,
                "roundtrip mismatch for {comp:?}: got {back:?}"
            );
        }
    }

    #[test]
    fn raid_ui_action_queue_is_fifo_and_drains_cleanly() {
        let raid = RaidUi::new();
        let comp = PrimPath::new("/comps/main").unwrap();
        let anchor = Anchor {
            comp_ae_id: Some(7),
            comp_path: comp.clone(),
            layer_ae_id: None,
            layer_path: None,
            property: None,
            time_flicks: Some(0),
            viewport_pos: None,
            zoom: None,
            follow_peer: None,
        };
        raid.push_action(RaidUiAction::SetStatus {
            status: Some(StatusSlot {
                tag: "auto_adjusting".into(),
                note: None,
                busy_comp_ae_id: None,
                busy_comp_path: None,
                caution: true,
                auto: false,
                updated_ms: 1,
            }),
        });
        raid.push_action(RaidUiAction::SetCautionComp {
            comp: None,
            active: true,
        });
        raid.push_action(RaidUiAction::OpenSupport {
            message: "Need roto".into(),
            anchor,
        });
        raid.push_action(RaidUiAction::ClaimSupport {
            ticket_id: "t1".into(),
        });
        raid.push_action(RaidUiAction::CompleteSupport {
            ticket_id: "t1".into(),
        });
        raid.push_action(RaidUiAction::SetProjectStage {
            stage: ProjectStage::InReview,
            reason: "check".into(),
        });
        raid.push_action(RaidUiAction::SetMemberAssignment {
            work: "1-30".into(),
        });
        raid.push_action(RaidUiAction::SendChat {
            text: "hi".into(),
            anchor: None,
        });
        raid.push_action(RaidUiAction::SendCompChat {
            comp_ae_id: Some(7),
            comp_path: comp.clone(),
            text: "note".into(),
            anchor: None,
        });
        raid.push_action(RaidUiAction::ArchiveRoundAndAdvance {
            comp_ae_id: Some(7),
            comp_path: comp.clone(),
            current_round: 1,
            next_label: "V2".into(),
        });
        raid.push_action(RaidUiAction::RenameRound {
            comp_ae_id: Some(7),
            comp_path: comp,
            round: 2,
            label: "Final".into(),
        });
        raid.push_action(RaidUiAction::ArchiveResolved);
        raid.push_action(RaidUiAction::OpenBoardTab);

        let drained = raid.drain_actions();
        assert_eq!(drained.len(), 13);
        assert!(matches!(drained[0], RaidUiAction::SetStatus { .. }));
        assert!(matches!(drained[1], RaidUiAction::SetCautionComp { .. }));
        assert!(matches!(drained[2], RaidUiAction::OpenSupport { .. }));
        assert!(matches!(drained[3], RaidUiAction::ClaimSupport { .. }));
        assert!(matches!(drained[4], RaidUiAction::CompleteSupport { .. }));
        assert!(matches!(drained[5], RaidUiAction::SetProjectStage { .. }));
        assert!(matches!(
            drained[6],
            RaidUiAction::SetMemberAssignment { .. }
        ));
        assert!(matches!(drained[7], RaidUiAction::SendChat { .. }));
        assert!(matches!(drained[8], RaidUiAction::SendCompChat { .. }));
        assert!(matches!(
            drained[9],
            RaidUiAction::ArchiveRoundAndAdvance { .. }
        ));
        assert!(matches!(drained[10], RaidUiAction::RenameRound { .. }));
        assert!(matches!(drained[11], RaidUiAction::ArchiveResolved));
        assert!(matches!(drained[12], RaidUiAction::OpenBoardTab));
        assert!(raid.drain_actions().is_empty());
    }

    #[test]
    fn raid_ui_registers_replaces_and_clamps_three_builtin_tabs() {
        let raid = RaidUi::new();
        assert_eq!(BUILTIN_TAB_COUNT, 3);
        assert_eq!(raid.extra_tab_count(), 0);
        raid.set_active_tab(99);
        assert_eq!(raid.active_tab(), 2);

        raid.register_tab(Box::new(DummyTab));
        assert_eq!(raid.extra_tab_count(), 1);
        raid.register_tab(Box::new(DummyTab));
        assert_eq!(raid.extra_tab_count(), 1);

        raid.set_active_tab(3);
        assert_eq!(raid.active_tab(), 3);
        raid.set_panel_visible(true);
        assert!(raid.panel_visible());

        raid.mutate_state(|s| s.unread_comms = 5);
        let headers = raid.extra_tab_headers();
        assert_eq!(headers, vec![("dummy", "Dummy".to_owned(), 5)]);
    }

    #[test]
    fn round_draft_tracks_active_and_normalizes_freehand_drag() {
        let comp = PrimPath::new("/comps/shot1").unwrap();
        let mut draft = RaidDraft::default();
        assert_eq!(draft.hud_chat_scope, HudChatScope::Comp);
        assert_eq!(draft.chat_scope, HudChatScope::Comp);
        assert_eq!(draft.viewing_round_for(&comp, Some(12), 2), 2);
        assert_eq!(RaidDraft::comp_round_key(&comp, Some(12)), "ae:12");
        assert_eq!(RaidDraft::comp_round_key(&comp, None), "path:/comps/shot1");

        draft.set_viewing_round(&comp, Some(12), Some(1));
        assert_eq!(draft.viewing_round_for(&comp, Some(12), 3), 1);
        draft.set_viewing_round(&comp, Some(12), None);
        assert_eq!(draft.viewing_round_for(&comp, Some(12), 3), 3);

        let mut drag =
            RegionDragState::start(comp, Some(12), pos2(200.0, 150.0), [400.0, 300.0], 0);
        drag.push_point(pos2(120.0, 100.0), [100.0, 50.0]);
        drag.push_point(pos2(180.0, 180.0), [300.0, 200.0]);
        assert_eq!(drag.comp_rect(), [100.0, 50.0, 400.0, 300.0]);
        assert!(drag.max_excursion_px() > 80.0);
        assert_eq!(drag.points_comp.len(), 3);
    }

    #[test]
    fn i18n_table_registers_and_translates_six_state_status_tags() {
        register_i18n();
        for key in [
            "Project",
            "Comp",
            "Party",
            "Chat",
            "Global channel",
            "Hold this comp",
            "Need help",
            "{n} online",
            "Clear status",
            "{n} open",
            "What do you need help with?",
            "Complete support",
            "HELP NEEDED",
            "Support",
            "· {name} claimed",
            "Claim",
            "Complete",
            "Shift+Alt+Middle: Pin / Lasso",
            "Middle click: Pin · Drag: Lasso",
            "Ping wheel (max 8)",
            "Add signal",
            "Cycle color",
            "Remove signal",
            "Marked by {author} · {age}",
            "Click to edit or reply",
            "Notified: {names}",
            "Click to return to your view",
            "Return",
            "Return to {comp}",
            "Annotations",
            "Project memos",
            "Add memo",
            "Memo title...",
            "Archive done memos",
            "No open annotations.",
            "Hint: Shift+Alt+Middle on canvas to pin or lasso.",
            "Ping",
            "Reminders",
            "Mark all read",
            "Clear all",
            "No @ mentions yet",
            "@Mention",
            "{name} mentioned you",
            "Me",
            "My assignment",
            "Force advance",
            "Members missing assignment: {names}",
            "HUD Pins",
            "Danmaku",
            "HUD Sound",
            "Global feed",
            "Quick phrases",
            "Unresolved",
            "In progress",
            "In review",
            "Completed",
            "Archived",
            "Ready check",
            "Summon party",
            "Plugin checkup",
            "Plugin checkup · {n} missing",
            "Plugin checkup · {n} peer-only",
            "All plugins aligned",
            "Missing {n} plugin(s)",
            "Missing plugins ({n})",
            "Delete",
            "Confirm?",
            "Add region",
            "Add quest",
            "Go & Follow",
            "View checklist",
            "Dismiss",
            "Off",
            "Hide HUD",
            "Show Raid HUD",
        ] {
            assert!(
                bae_ui::i18n::has_translation(key),
                "missing ZH translation for key {key:?}"
            );
            assert!(
                !bae_ui::i18n::translation(key).unwrap().is_empty(),
                "empty ZH translation for key {key:?}"
            );
        }

        assert_eq!(status_tag_label("auto_afk"), "AFK");
        assert_eq!(status_tag_label("auto_rendering"), "Rendering comp");
        assert_eq!(status_tag_label("auto_playing"), "Preview playback");
        assert_eq!(status_tag_label("auto_keying"), "Keying & mask");
        assert_eq!(status_tag_label("auto_text"), "Text & shape");
        assert_eq!(status_tag_label("auto_adjusting"), "Adjusting");
        assert_eq!(status_tag_label("auto_editing"), "Adjusting");
        assert_eq!(status_tag_label("auto_grading"), "Adjusting");
        assert_eq!(status_tag_label("auto_animating"), "Adjusting");
        assert_eq!(status_tag_label("need_help"), "Need help");
        assert_eq!(status_tag_label("caution"), "Hold this comp");
        assert_eq!(status_tag_label("custom_tag"), "custom_tag");
    }
}
