//! Shared App resource (`RaidUi`), coordinate mapping, UI action queue, and plug-in tab trait.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use bae_model::PrimPath;
use bae_raid::{
    Anchor, ProjectStage, RaidConnectionState, RaidPrefs, RaidRecord, RaidState, ReadyVoteState,
    StatusSlot, WheelSlice,
};
use bae_ui::PanelContext;
use egui::{Color32, Pos2, pos2};

/// Number of built-in tabs (`Annotations`, `Party`, `Chat`).
pub const BUILTIN_TAB_COUNT: usize = 3;

/// Maximum freehand lasso vertices retained per drag to stay safely within record size limits.
pub const MAX_FREEHAND_POINTS: usize = 120;

/// Comp-space to screen-space mapping matching `bae-ui-motion`'s viewer `View`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewMapping {
    pub origin: Pos2,
    pub scale: f32,
    pub aspect: f32,
}

impl ViewMapping {
    /// Convert a composition-space pixel coordinate `[x, y]` into screen points.
    pub fn to_screen(&self, comp_pos: [f64; 2]) -> Pos2 {
        pos2(
            self.origin.x + comp_pos[0] as f32 * self.scale * self.aspect,
            self.origin.y + comp_pos[1] as f32 * self.scale,
        )
    }

    /// Convert a screen point into composition-space pixel coordinates `[x, y]`.
    pub fn to_comp(&self, screen_pos: Pos2) -> [f64; 2] {
        let sx = self.scale * self.aspect;
        [
            f64::from((screen_pos.x - self.origin.x) / sx),
            f64::from((screen_pos.y - self.origin.y) / self.scale),
        ]
    }
}

/// Lightweight collaborator row passed from `bae-ui-motion` into [`crate::collaborators_panel_ui`].
#[derive(Clone, Debug, PartialEq)]
pub struct CollaboratorEntry {
    pub id: String,
    pub name: String,
    pub color: Color32,
    pub location: String,
    pub following: bool,
    pub is_agent: bool,
}

/// Target channel for the viewer's bottom-left quick-chat bar and unified Chat tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HudChatScope {
    #[default]
    Comp,
    Global,
}

/// Active `Shift+Middle` pointer drag creating either a pin or a freehand lasso region.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionDragState {
    pub comp_path: PrimPath,
    pub comp_ae_id: Option<i32>,
    pub start_screen: Pos2,
    pub current_screen: Pos2,
    pub start_comp: [f64; 2],
    pub current_comp: [f64; 2],
    pub points_screen: Vec<Pos2>,
    pub points_comp: Vec<[f64; 2]>,
    pub time_flicks: i64,
}

impl RegionDragState {
    /// Start a new drag seeded with the initial press position.
    pub fn start(
        comp_path: PrimPath,
        comp_ae_id: Option<i32>,
        screen: Pos2,
        comp: [f64; 2],
        time_flicks: i64,
    ) -> Self {
        Self {
            comp_path,
            comp_ae_id,
            start_screen: screen,
            current_screen: screen,
            start_comp: comp,
            current_comp: comp,
            points_screen: vec![screen],
            points_comp: vec![comp],
            time_flicks,
        }
    }

    /// Record a new stroke sample when moved far enough from the last vertex.
    pub fn push_point(&mut self, screen: Pos2, comp: [f64; 2]) {
        self.current_screen = screen;
        self.current_comp = comp;
        let far_enough = self
            .points_screen
            .last()
            .is_none_or(|last| (*last - screen).length() >= 3.0);
        if far_enough && self.points_screen.len() < MAX_FREEHAND_POINTS {
            self.points_screen.push(screen);
            self.points_comp.push(comp);
        }
    }

    /// Maximum screen-space excursion from the press point across the whole drag.
    pub fn max_excursion_px(&self) -> f32 {
        self.points_screen
            .iter()
            .map(|p| (*p - self.start_screen).length())
            .fold((self.current_screen - self.start_screen).length(), f32::max)
    }

    /// Normalized comp-space bounding box `[x0, y0, x1, y1]`.
    pub fn comp_rect(&self) -> [f64; 4] {
        if let Some(first) = self.points_comp.first() {
            let mut min_x = first[0];
            let mut min_y = first[1];
            let mut max_x = first[0];
            let mut max_y = first[1];
            for p in self.points_comp.iter().skip(1) {
                min_x = min_x.min(p[0]);
                min_y = min_y.min(p[1]);
                max_x = max_x.max(p[0]);
                max_y = max_y.max(p[1]);
            }
            min_x = min_x.min(self.current_comp[0]);
            min_y = min_y.min(self.current_comp[1]);
            max_x = max_x.max(self.current_comp[0]);
            max_y = max_y.max(self.current_comp[1]);
            [min_x, min_y, max_x, max_y]
        } else {
            [
                self.start_comp[0].min(self.current_comp[0]),
                self.start_comp[1].min(self.current_comp[1]),
                self.start_comp[0].max(self.current_comp[0]),
                self.start_comp[1].max(self.current_comp[1]),
            ]
        }
    }

    /// Average comp-space centroid across the freehand lasso vertices (or box center).
    pub fn comp_centroid(&self) -> [f64; 2] {
        if self.points_comp.len() >= 3 {
            let n = self.points_comp.len() as f64;
            let (sx, sy) = self
                .points_comp
                .iter()
                .fold((0.0, 0.0), |(ax, ay), p| (ax + p[0], ay + p[1]));
            [sx / n, sy / n]
        } else {
            let [x0, y0, x1, y1] = self.comp_rect();
            [(x0 + x1) * 0.5, (y0 + y1) * 0.5]
        }
    }
}

/// High-level intent emitted by `bae-raid-ui` widgets and drained by the shell.
#[derive(Clone, Debug, PartialEq)]
pub enum RaidUiAction {
    SetStatus {
        status: Option<StatusSlot>,
    },
    SetCautionComp {
        comp: Option<Anchor>,
        active: bool,
    },
    SetNeedHelp(bool),
    OpenSupport {
        message: String,
        anchor: Anchor,
    },
    ClaimSupport {
        ticket_id: String,
    },
    CompleteSupport {
        ticket_id: String,
    },
    SetProjectStage {
        stage: ProjectStage,
        reason: String,
    },
    SetMemberAssignment {
        work: String,
    },
    SendChat {
        text: String,
        anchor: Option<Anchor>,
    },
    SendCompChat {
        comp_ae_id: Option<i32>,
        comp_path: PrimPath,
        text: String,
        anchor: Option<Anchor>,
    },
    SendPing {
        slice_id: String,
        label: String,
        anchor: Anchor,
    },
    SendMentionPing {
        target_client_id: String,
        target_name: String,
        color: [u8; 3],
        anchor: Anchor,
    },
    StartReadyCheck {
        prompt: String,
    },
    VoteReadyCheck {
        check_id: String,
        state: ReadyVoteState,
        reason: Option<String>,
    },
    SendSummon {
        message: String,
        anchor: Anchor,
    },
    UpsertRecord(RaidRecord),
    ArchiveResolved,
    ArchiveRoundAndAdvance {
        comp_ae_id: Option<i32>,
        comp_path: PrimPath,
        current_round: u32,
        next_label: String,
    },
    RenameRound {
        comp_ae_id: Option<i32>,
        comp_path: PrimPath,
        round: u32,
        label: String,
    },
    SavePrefs(RaidPrefs),
    DismissBanner {
        key: String,
    },
    OpenBoardTab,
}

/// Filter applied to the Project tab's Quest list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoardFilter {
    #[default]
    Open,
    All,
    ThisComp,
}

/// Transient state for the viewer's anchored annotation popup (pin or freehand region).
#[derive(Clone, Debug, PartialEq)]
pub enum PinPopupState {
    Viewing {
        record_id: String,
        reply_draft: String,
        reply_mentions: Vec<(String, String)>,
        /// Set when user marks the annotation Completed so the popup fades out cleanly.
        closing_since_ms: Option<i64>,
    },
    Creating {
        anchor: Anchor,
        rect: Option<[f64; 4]>,
        points: Option<Vec<[f64; 2]>>,
        title: String,
        body: String,
        mentions: Vec<(String, String)>,
    },
}

/// Transient state for the viewer's radial tactical ping wheel.
#[derive(Clone, Debug, PartialEq)]
pub struct PingWheelState {
    pub center: Pos2,
    pub anchor: Anchor,
    pub via_secondary: bool,
    pub at_submenu_open: bool,
}

/// Inline editor state for an advisory plugin download hint (`RECORD_PLUGIN_HINT`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginHintDraft {
    pub plugin_id: String,
    pub plugin_name: String,
    pub download_url: String,
    pub recommended_version: String,
}

/// Transient UI draft state preserved across frames inside [`RaidUi`].
#[derive(Clone, Debug)]
pub struct RaidDraft {
    pub chat_draft: String,
    pub attach_anchor: bool,
    pub comp_chat_text: String,
    pub comp_chat_attach_anchor: bool,
    pub chat_scope: HudChatScope,
    pub ready_check_prompt: String,
    pub ready_vote_reason: String,
    pub ready_check_composer_open: bool,
    pub project_stage_reason: String,
    pub project_stage_history_open: bool,
    pub project_viewing_round: Option<u32>,
    /// Manual expand/collapse toggles per comp key relative to default
    /// (active comp expanded, non-active comps collapsed).
    pub toggled_comp_groups: HashSet<String>,
    pub my_assignment_draft: Option<String>,
    pub board_filter: BoardFilter,
    pub quest_composer_open: bool,
    pub quest_title: String,
    pub quest_body: String,
    pub expanded_record_id: Option<String>,
    pub reply_drafts: BTreeMap<String, String>,
    pub pin_popup: Option<PinPopupState>,
    pub spotlight_record: Option<(String, i64)>,
    pub ping_wheel: Option<PingWheelState>,
    pub region_drag: Option<RegionDragState>,
    pub plugin_hint_editor: Option<PluginHintDraft>,
    pub plugin_checkup_expanded: bool,
    pub peer_only_expanded: bool,
    pub pending_delete_record_id: Option<String>,
    pub active_comp_hint: Option<PrimPath>,
    /// Saved local viewport anchor recorded before jumping to a teammate chip in the live room.
    pub return_anchor: Option<Anchor>,
    /// Selected review round per composition key (`ae:<id>` or `path:<path>`).
    /// Missing entries track `RaidState::active_round_for`.
    pub viewing_round: HashMap<String, u32>,
    /// Zen mode: hides all four viewer HUD corners into a tiny restore pill.
    pub hud_hidden: bool,
    /// Opt-in solo mode enabling full Raid HUD and 4-tab panel locally without a Hub.
    pub solo_collab_enabled: bool,
    pub hud_chat_open: bool,
    pub hud_chat_focus: bool,
    pub hud_chat_scope: HudChatScope,
    pub hud_chat_text: String,
    pub hud_chat_attach_anchor: bool,
    pub hud_status_menu_open: bool,
    pub hud_support_open: bool,
    pub hud_support_text: String,
    pub hud_round_menu_open: bool,
    pub hud_settings_menu_open: bool,
    pub hud_room_expanded: bool,
    pub hud_macros_open: bool,
    pub hud_reminders_open: bool,
    pub hud_missing_plugins_open: bool,
    pub round_next_label: String,
    /// Live working copy of ping wheel slices while HUD Settings is open (prevents dropped keystrokes).
    pub settings_slices_draft: Option<Vec<WheelSlice>>,
}

impl Default for RaidDraft {
    fn default() -> Self {
        Self {
            chat_draft: String::new(),
            attach_anchor: true,
            comp_chat_text: String::new(),
            comp_chat_attach_anchor: true,
            chat_scope: HudChatScope::Comp,
            ready_check_prompt: String::new(),
            ready_vote_reason: String::new(),
            ready_check_composer_open: false,
            project_stage_reason: String::new(),
            project_stage_history_open: false,
            project_viewing_round: None,
            toggled_comp_groups: HashSet::new(),
            my_assignment_draft: None,
            board_filter: BoardFilter::Open,
            quest_composer_open: false,
            quest_title: String::new(),
            quest_body: String::new(),
            expanded_record_id: None,
            reply_drafts: BTreeMap::new(),
            pin_popup: None,
            spotlight_record: None,
            ping_wheel: None,
            region_drag: None,
            plugin_hint_editor: None,
            plugin_checkup_expanded: false,
            peer_only_expanded: false,
            pending_delete_record_id: None,
            active_comp_hint: None,
            return_anchor: None,
            viewing_round: HashMap::new(),
            hud_hidden: false,
            solo_collab_enabled: false,
            hud_chat_open: false,
            hud_chat_focus: false,
            hud_chat_scope: HudChatScope::Comp,
            hud_chat_text: String::new(),
            hud_chat_attach_anchor: false,
            hud_status_menu_open: false,
            hud_support_open: false,
            hud_support_text: String::new(),
            hud_round_menu_open: false,
            hud_settings_menu_open: false,
            hud_room_expanded: true,
            hud_macros_open: false,
            hud_reminders_open: false,
            hud_missing_plugins_open: false,
            round_next_label: String::new(),
            settings_slices_draft: None,
        }
    }
}

impl RaidDraft {
    /// Stable map key for per-composition review round selection.
    pub fn comp_round_key(comp_path: &PrimPath, comp_ae_id: Option<i32>) -> String {
        bae_raid::records::comp_scope_key(comp_ae_id, comp_path)
    }

    /// Resolve which review round is currently selected for `(comp_path, comp_ae_id)`.
    pub fn viewing_round_for(
        &self,
        comp_path: &PrimPath,
        comp_ae_id: Option<i32>,
        active_round: u32,
    ) -> u32 {
        let key = Self::comp_round_key(comp_path, comp_ae_id);
        self.viewing_round
            .get(&key)
            .copied()
            .unwrap_or(active_round)
            .max(1)
    }

    /// Pin the viewed round for `(comp_path, comp_ae_id)`, or pass `None` to follow active.
    pub fn set_viewing_round(
        &mut self,
        comp_path: &PrimPath,
        comp_ae_id: Option<i32>,
        round: Option<u32>,
    ) {
        let key = Self::comp_round_key(comp_path, comp_ae_id);
        match round {
            Some(r) => {
                self.viewing_round.insert(key, r.max(1));
            }
            None => {
                self.viewing_round.remove(&key);
            }
        }
    }

    /// Clear per-project transient UI state while preserving persistent view preferences
    /// such as `hud_hidden` and `hud_room_expanded`.
    pub fn reset_for_project(&mut self) {
        self.chat_draft.clear();
        self.comp_chat_text.clear();
        self.chat_scope = HudChatScope::Comp;
        self.ready_check_prompt.clear();
        self.ready_vote_reason.clear();
        self.ready_check_composer_open = false;
        self.project_stage_reason.clear();
        self.project_stage_history_open = false;
        self.project_viewing_round = None;
        self.toggled_comp_groups.clear();
        self.my_assignment_draft = None;
        self.quest_composer_open = false;
        self.quest_title.clear();
        self.quest_body.clear();
        self.expanded_record_id = None;
        self.reply_drafts.clear();
        self.pin_popup = None;
        self.spotlight_record = None;
        self.ping_wheel = None;
        self.region_drag = None;
        self.plugin_hint_editor = None;
        self.plugin_checkup_expanded = false;
        self.pending_delete_record_id = None;
        self.active_comp_hint = None;
        self.return_anchor = None;
        self.viewing_round.clear();
        self.hud_chat_open = false;
        self.hud_chat_focus = false;
        self.hud_chat_text.clear();
        self.hud_chat_attach_anchor = false;
        self.hud_status_menu_open = false;
        self.hud_support_open = false;
        self.hud_support_text.clear();
        self.hud_round_menu_open = false;
        self.hud_settings_menu_open = false;
        self.hud_macros_open = false;
        self.hud_reminders_open = false;
        self.hud_missing_plugins_open = false;
        self.round_next_label.clear();
        self.settings_slices_draft = None;
    }

    /// Close streaming-only viewer overlays while preserving a solo pin popup.
    pub(crate) fn close_streaming_overlays(&mut self) -> bool {
        let changed = self.hud_status_menu_open
            || self.hud_support_open
            || self.hud_round_menu_open
            || self.hud_settings_menu_open
            || self.hud_chat_open
            || self.hud_chat_focus
            || self.hud_macros_open
            || self.hud_reminders_open
            || self.hud_missing_plugins_open
            || self.ping_wheel.is_some()
            || self.region_drag.is_some();
        if changed {
            self.hud_status_menu_open = false;
            self.hud_support_open = false;
            self.hud_round_menu_open = false;
            self.hud_settings_menu_open = false;
            self.hud_chat_open = false;
            self.hud_chat_focus = false;
            self.hud_macros_open = false;
            self.hud_reminders_open = false;
            self.hud_missing_plugins_open = false;
            self.ping_wheel = None;
            self.region_drag = None;
            self.settings_slices_draft = None;
        }
        changed
    }

    /// Close all transient viewer popups, menus, chat bar, wheel, and active drag.
    pub(crate) fn close_transient_overlays(&mut self) -> bool {
        let streaming = self.close_streaming_overlays();
        let popup = self.pin_popup.take().is_some();
        streaming || popup
    }

    /// Whether any dismissible overlay belonging to `mode` is currently open.
    pub(crate) fn has_dismissible_for(&self, mode: crate::viewer::ViewerHudMode) -> bool {
        match mode {
            crate::viewer::ViewerHudMode::Off | crate::viewer::ViewerHudMode::Zen => false,
            crate::viewer::ViewerHudMode::PinsOnly => self.pin_popup.is_some(),
            crate::viewer::ViewerHudMode::Full => {
                self.ping_wheel.is_some()
                    || self.region_drag.is_some()
                    || self.pin_popup.is_some()
                    || self.hud_status_menu_open
                    || self.hud_round_menu_open
                    || self.hud_settings_menu_open
                    || self.hud_reminders_open
                    || self.hud_missing_plugins_open
                    || self.hud_chat_open
            }
        }
    }
}

/// Extension point for adding custom tabs inside `CollaboratorsPanel`.
pub trait RaidTab: Send + Sync {
    fn id(&self) -> &'static str;
    fn title(&self) -> String;
    fn badge(&self, _state: &RaidState) -> usize {
        0
    }
    fn ui(&mut self, ui: &mut egui::Ui, cx: &mut PanelContext<'_>, raid: &RaidUi);
}

#[derive(Default)]
struct RaidUiInner {
    state: RaidState,
    active_tab: usize,
    panel_visible: bool,
    pending_actions: Vec<RaidUiAction>,
    draft: RaidDraft,
}

/// Thread-safe App resource holding raid state, transient drafts, action queue, and plug-in tabs.
#[derive(Clone, Default)]
pub struct RaidUi {
    inner: Arc<RwLock<RaidUiInner>>,
    tabs: Arc<Mutex<Vec<Box<dyn RaidTab>>>>,
}

impl RaidUi {
    /// Construct a fresh [`RaidUi`] resource with empty state and no extra plug-in tabs.
    pub fn new() -> Self {
        Self::default()
    }

    /// Read the aggregated [`RaidState`] under a shared lock.
    pub fn read_state<R>(&self, f: impl FnOnce(&RaidState) -> R) -> R {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        f(&guard.state)
    }

    /// Mutate the aggregated [`RaidState`] under an exclusive lock.
    pub fn mutate_state<R>(&self, f: impl FnOnce(&mut RaidState) -> R) -> R {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        f(&mut guard.state)
    }

    /// Read transient UI draft state under a shared lock.
    pub fn read_draft<R>(&self, f: impl FnOnce(&RaidDraft) -> R) -> R {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        f(&guard.draft)
    }

    /// Mutate transient UI draft state under an exclusive lock.
    pub fn mutate_draft<R>(&self, f: impl FnOnce(&mut RaidDraft) -> R) -> R {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        f(&mut guard.draft)
    }

    /// Reset both raid state and per-project transient draft state under a single write lock.
    ///
    /// Preserves machine-local preference saves already queued in `pending_actions`.
    pub fn reset_for_project(&self) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.state.reset_for_project();
        guard.draft.reset_for_project();
        guard
            .pending_actions
            .retain(|a| matches!(a, RaidUiAction::SavePrefs(_)));
    }

    /// Whether collaboration UI is effectively active (connected/reconnecting OR solo opt-in).
    pub fn effective_collab_active(&self) -> bool {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.state.is_collab_active() || guard.draft.solo_collab_enabled
    }

    /// Update the collaboration connection state only when it changes to avoid write-lock churn.
    pub fn set_connection(&self, conn: RaidConnectionState) {
        {
            let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
            if guard.state.connection == conn {
                return;
            }
        }
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.state.set_connection(conn);
    }

    /// Queue a UI action intent for the shell to execute.
    pub fn push_action(&self, action: RaidUiAction) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.pending_actions.push(action);
    }

    /// Drain all queued UI actions in FIFO order.
    pub fn drain_actions(&self) -> Vec<RaidUiAction> {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut guard.pending_actions)
    }

    /// Register a plug-in tab appended after the built-in Annotations/Party/Chat tabs.
    pub fn register_tab(&self, tab: Box<dyn RaidTab>) {
        let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = tabs.iter_mut().find(|t| t.id() == tab.id()) {
            *existing = tab;
        } else {
            tabs.push(tab);
        }
    }

    /// Number of registered plug-in tabs (excluding the 3 built-in tabs).
    pub fn extra_tab_count(&self) -> usize {
        self.tabs.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Return the metadata `(id, title, badge)` of registered plug-in tabs.
    pub(crate) fn extra_tab_headers(&self) -> Vec<(&'static str, String, usize)> {
        let state_badges = |tabs: &[Box<dyn RaidTab>]| {
            self.read_state(|s| {
                tabs.iter()
                    .map(|t| (t.id(), t.title(), t.badge(s)))
                    .collect()
            })
        };
        let tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        state_badges(&tabs)
    }

    /// Render the plug-in tab at `extra_index` without holding `self.inner`'s lock.
    pub(crate) fn render_extra_tab(
        &self,
        extra_index: usize,
        ui: &mut egui::Ui,
        cx: &mut PanelContext<'_>,
    ) {
        let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tab) = tabs.get_mut(extra_index) {
            tab.ui(ui, cx, self);
        }
    }

    /// Current selected tab index (`0 = Annotations`, `1 = Party`, `2 = Chat`, `>= 3 = plug-in`).
    pub fn active_tab(&self) -> usize {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .active_tab
    }

    /// Set the active tab index, clamping to the available tab count.
    pub fn set_active_tab(&self, index: usize) {
        let total = BUILTIN_TAB_COUNT + self.extra_tab_count();
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.active_tab = index.min(total.saturating_sub(1));
    }

    /// Whether the `CollaboratorsPanel` is currently visible.
    pub fn panel_visible(&self) -> bool {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .panel_visible
    }

    /// Record whether `CollaboratorsPanel` is currently visible.
    pub fn set_panel_visible(&self, visible: bool) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.panel_visible = visible;
    }
}

/// Return a record's jump anchor, centering `viewport_pos` on region polygons or boxes.
pub(crate) fn anchor_for_record(rec: &RaidRecord) -> Option<Anchor> {
    let mut anchor = rec.anchor.clone()?;
    if let Some(points) = rec.region_points()
        && !points.is_empty()
    {
        let n = points.len() as f64;
        let (sx, sy) = points.iter().fold((0.0_f64, 0.0_f64), |(ax, ay), p| {
            (ax + f64::from(p[0]), ay + f64::from(p[1]))
        });
        anchor.viewport_pos = Some([sx / n, sy / n]);
    } else if let Some([x0, y0, x1, y1]) = rec.region_rect() {
        anchor.viewport_pos = Some([(x0 + x1) * 0.5, (y0 + y1) * 0.5]);
    }
    Some(anchor)
}

/// Current wall-clock timestamp in Unix milliseconds.
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
