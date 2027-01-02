//! Connection details stay out of logged, replayable invocations.
use crate::versions::ids;
use bae_platform::{
    AppDirs,
    connections::{Book, Error, Place, hub_address},
};
use bae_ui::Accessible as _;
use bae_ui::dialog::{self, Outcome};
use bae_ui::theme::color;
use bae_ui::{PanelContext, tr};
use egui::Ui;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const DAY_MS: i64 = 86_400_000;
const MAX_HUB_HISTORY: usize = 8;
const HUB_HISTORY_FILE: &str = "hub-recent.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RememberDays {
    None,
    Three,
    #[default]
    Seven,
}

impl RememberDays {
    fn days(self) -> Option<u32> {
        match self {
            Self::None => None,
            Self::Three => Some(3),
            Self::Seven => Some(7),
        }
    }

    fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::None,
            3 => Self::Three,
            _ => Self::Seven,
        }
    }

    fn as_u32(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Three => 3,
            Self::Seven => 7,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HubHistoryEntry {
    address: String,
    project: String,
    token: String,
    saved_ms: i64,
    expires_ms: i64,
}

#[derive(Clone, Debug)]
struct HubHistory {
    retention: RememberDays,
    entries: Vec<HubHistoryEntry>,
}

impl Default for HubHistory {
    fn default() -> Self {
        Self {
            retention: RememberDays::Seven,
            entries: Vec::new(),
        }
    }
}

fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

impl HubHistory {
    fn path(dirs: &AppDirs) -> std::path::PathBuf {
        dirs.state.join(HUB_HISTORY_FILE)
    }

    fn load_at(path: &Path, now_ms: i64) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
            return Self::default();
        };
        let retention = root
            .get("retention")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .map_or(RememberDays::Seven, RememberDays::from_u32);
        let raw_entries = root
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        let raw_len = raw_entries.len();
        let mut entries = Vec::new();
        for item in raw_entries {
            let address = item
                .get("address")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            let project = item
                .get("project")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            let token = item
                .get("token")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let saved_ms = item
                .get("saved_ms")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let expires_ms = item
                .get("expires_ms")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            if address.is_empty() || project.is_empty() || expires_ms <= now_ms {
                continue;
            }
            entries.push(HubHistoryEntry {
                address,
                project,
                token,
                saved_ms,
                expires_ms,
            });
        }
        entries.truncate(MAX_HUB_HISTORY);
        let history = Self { retention, entries };
        if history.entries.len() < raw_len {
            let _ = history.save_at(path);
        }
        history
    }

    fn load(dirs: &AppDirs, now_ms: i64) -> Self {
        Self::load_at(&Self::path(dirs), now_ms)
    }

    fn save_at(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let entries: Vec<serde_json::Value> = self
            .entries
            .iter()
            .map(|e| {
                serde_json::json!({
                    "address": e.address,
                    "project": e.project,
                    "token": e.token,
                    "saved_ms": e.saved_ms,
                    "expires_ms": e.expires_ms,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "retention": self.retention.as_u32(),
            "entries": entries,
        });
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension(format!("tmp-{}", Uuid::new_v4()));
        let res = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
            }
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            if let Err(err) = fs::rename(&tmp, path) {
                if path.exists() {
                    let _ = fs::remove_file(path);
                    fs::rename(&tmp, path)?;
                } else {
                    return Err(err);
                }
            }
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    fn save(&self, dirs: &AppDirs) -> std::io::Result<()> {
        self.save_at(&Self::path(dirs))
    }

    fn record(
        &mut self,
        address: &str,
        project: &str,
        token: &str,
        retention: RememberDays,
        now_ms: i64,
    ) {
        self.retention = retention;
        let addr = address.trim();
        let proj = project.trim();
        if let Some(days) = retention.days()
            && !addr.is_empty()
            && !proj.is_empty()
        {
            self.entries
                .retain(|e| !(e.address.eq_ignore_ascii_case(addr) && e.project == proj));
            self.entries.insert(
                0,
                HubHistoryEntry {
                    address: addr.to_owned(),
                    project: proj.to_owned(),
                    token: token.to_owned(),
                    saved_ms: now_ms,
                    expires_ms: now_ms.saturating_add(i64::from(days).saturating_mul(DAY_MS)),
                },
            );
            self.entries.truncate(MAX_HUB_HISTORY);
        }
    }

    fn remove(&mut self, idx: usize) {
        if idx < self.entries.len() {
            self.entries.remove(idx);
        }
    }
}

fn remaining_label(expires_ms: i64, now_ms: i64) -> String {
    let rem_ms = expires_ms.saturating_sub(now_ms).max(0);
    let days = rem_ms / DAY_MS;
    if days >= 1 {
        tr("{n}d left").replace("{n}", &days.to_string())
    } else {
        tr("<1d left").to_owned()
    }
}

pub(crate) type Answer = Option<Option<(&'static str, serde_json::Value)>>;
type Job = Box<dyn FnOnce() + Send>;
type Details = (Place, String, Option<String>);

#[derive(Default)]
pub struct HubLogin {
    pending: Mutex<Option<(String, Details)>>,
    dialog: Arc<Mutex<Option<Box<crate::invite::Form>>>>,
    pub(crate) options: Arc<Mutex<crate::invite::Options>>,
    queue: OnceLock<Option<mpsc::Sender<Job>>>,
    notice: Arc<Mutex<Option<Error>>>,
    pub(crate) active: Mutex<Option<(Place, String)>>,
}

impl HubLogin {
    /// Only an authenticated team owner has a member list. The request
    /// stays out of command history and never contains a credential.
    pub fn manage_member(resources: &bae_app::Resources, client: &str) {
        let Some(login) = resources.get::<Arc<Self>>() else {
            return;
        };
        let active = login.active.lock().unwrap();
        if let Some((Place::Secure(peer), project)) = &*active
            && (peer.hosted || peer.managed)
            && !bae_ui::ProjectReadOnly::of(resources)
        {
            login.queue_dialog(crate::invite::Form::manage(
                peer.clone(),
                project.clone(),
                client,
            ));
        }
    }

    pub(crate) fn queue_dialog(&self, form: crate::invite::Form) {
        self.dialog
            .lock()
            .unwrap()
            .get_or_insert_with(|| Box::new(form));
    }
    pub(crate) fn next_dialog(&self) -> Option<Box<crate::invite::Form>> {
        self.dialog.lock().unwrap().take()
    }

    pub fn is_hub_request(&self, request: &serde_json::Value) -> bool {
        self.pending
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(id, (place, _, _))| {
                !matches!(place, Place::Folder(_)) && Some(id.as_str()) == request.as_str()
            })
    }

    pub fn take(&self, request: &serde_json::Value) -> Option<Details> {
        let id = request.as_str()?;
        let mut pending = self.pending.lock().unwrap();
        if pending.as_ref()?.0 != id {
            return None;
        }
        pending.take().map(|(_, details)| details)
    }

    pub(crate) fn prepare(&self, details: Details) -> serde_json::Value {
        let id = Uuid::new_v4().simple().to_string();
        *self.pending.lock().unwrap() = Some((id.clone(), details));
        id.into()
    }

    /// Keep a single writer. Opening the keychain may prompt, and even a
    /// settings folder can be a network volume.
    pub(crate) fn submit(&self, job: Job) -> Result<(), Error> {
        let queue = self.queue.get_or_init(|| {
            let (send, recv) = mpsc::channel::<Job>();
            std::thread::Builder::new()
                .name("bae-teams".into())
                .spawn(move || {
                    for job in recv {
                        job()
                    }
                })
                .ok()
                .map(|_| send)
        });
        queue
            .as_ref()
            .ok_or(Error::Settings)?
            .send(job)
            .map_err(|_| Error::Settings)
    }

    /// Run from the setup worker. Use the same writer as opening, renaming
    /// and deleting teams, then release it before looking through media.
    pub fn setup_team(
        &self,
        dirs: AppDirs,
        place: Place,
        project: String,
        root: Option<std::path::PathBuf>,
    ) -> Option<bae_platform::connections::Team> {
        let (tx, rx) = mpsc::channel();
        self.submit(Box::new(move || {
            let Ok(mut book) = Book::open(&dirs) else {
                return;
            };
            let Some(mut team) = book
                .entries()
                .iter()
                .find(|t| t.project == project && t.place == place)
                .cloned()
            else {
                return;
            };
            if let Some(folder) = root {
                if book.media_root(team.id, folder.clone()).is_err() {
                    return;
                }
                team.media_root = Some(folder);
            }
            let _ = tx.send(team);
        }))
        .ok()?;
        rx.recv().ok()
    }

    pub fn remember(
        &self,
        dirs: AppDirs,
        place: Place,
        project: String,
        secret: Option<String>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        *self.active.lock().unwrap() = Some((place.clone(), project.clone()));
        let notice = self.notice.clone();
        let dialog = self.dialog.clone();
        let options = self.options.clone();
        let queued = self.submit(Box::new(move || {
            let invite = matches!(&place, Place::Secure(p) if p.share_name.is_some());
            let moved = match &place {
                Place::Secure(p) => p.moved_from,
                _ => None,
            };
            let name = match &place {
                Place::Secure(p) => p.share_name.clone().unwrap_or_else(|| project.clone()),
                Place::Hub(_) => project.clone(),
                Place::Folder(path) => path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&project)
                    .to_owned(),
            };
            let save = Book::open(&dirs).and_then(|mut book| {
                let id = book.remember(&name, place, &project, secret.as_deref())?;
                if let Some(old) = moved
                    && old != id
                {
                    book.remove(old)?;
                }
                if invite && let Some(team) = book.entries().iter().find(|t| t.id == id) {
                    dialog.lock().unwrap().get_or_insert_with(|| {
                        Box::new(crate::invite::Form::after_share(
                            team.clone(),
                            moved.map(|_| std::mem::take(&mut *options.lock().unwrap())),
                        ))
                    });
                    wake();
                }
                Ok(())
            });
            if let Err(error) = save {
                *notice.lock().unwrap() = Some(error);
                wake();
            }
        }));
        if let Err(error) = queued {
            *self.notice.lock().unwrap() = Some(error);
        }
    }

    pub fn disconnected(&self) {
        *self.active.lock().unwrap() = None;
    }

    pub(crate) fn take_notice(&self) -> Option<Error> {
        self.notice.lock().unwrap().take()
    }
}

pub(crate) struct HubForm {
    join: bool,
    publish: bool,
    server_only: bool,
    address: String,
    project: String,
    token: String,
    focused: bool,
    folder: bool,
    history_loaded: bool,
    history: HubHistory,
    retention: RememberDays,
}

impl Default for HubForm {
    fn default() -> Self {
        Self {
            join: false,
            publish: false,
            server_only: false,
            address: String::new(),
            project: String::new(),
            token: String::new(),
            focused: false,
            folder: false,
            history_loaded: false,
            history: HubHistory::default(),
            retention: RememberDays::Seven,
        }
    }
}

impl HubForm {
    pub(crate) fn configure_server() -> Self {
        Self {
            address: "wss://".into(),
            server_only: true,
            ..Self::default()
        }
    }

    pub(crate) fn new(join: bool) -> Self {
        Self {
            join,
            ..Self::default()
        }
    }

    fn ensure_history_loaded(&mut self, dirs: Option<&AppDirs>, now_ms: i64) {
        if self.history_loaded {
            return;
        }
        self.history_loaded = true;
        if let Some(dirs) = dirs {
            self.history = HubHistory::load(dirs, now_ms);
            self.retention = self.history.retention;
            if self.server_only {
                if (self.address.is_empty() || self.address == "wss://")
                    && let Some(entry) = self
                        .history
                        .entries
                        .iter()
                        .find(|e| e.address.starts_with("wss://"))
                {
                    self.address = entry.address.clone();
                    self.project = entry.project.clone();
                    self.token = entry.token.clone();
                }
            } else if self.address.is_empty()
                && self.project.is_empty()
                && let Some(entry) = self.history.entries.first()
            {
                self.address = entry.address.clone();
                self.project = entry.project.clone();
                self.token = entry.token.clone();
            }
        }
    }

    pub(crate) fn ui(
        &mut self,
        ctx: &egui::Context,
        id: egui::Id,
        cx: &PanelContext<'_>,
    ) -> Answer {
        let dirs = cx.resources.get::<AppDirs>();
        let now = unix_now_ms();
        self.ensure_history_loaded(dirs, now);
        let title = if self.server_only {
            tr("Share on My Server")
        } else if self.join {
            tr("Connect Manually")
        } else {
            tr("Share Project to Hub")
        };
        let shown = dialog::window(ctx, id, title, |ui| self.form(ui, dirs, now));
        if self.folder {
            return Some(Some((ids::JOIN_FOLDER, serde_json::Value::Null)));
        }
        match shown {
            Some(Outcome::Ok) => {
                let login = cx.resources.get::<Arc<HubLogin>>()?;
                let project = self.project.trim().to_owned();
                let (address, tls) = self.endpoint();
                let place = Place::Hub(address.clone());
                place.validate(&project).ok()?;
                let token = Some(self.token.trim().to_owned()).filter(|s| !s.is_empty());
                self.history.record(
                    self.address.trim(),
                    &project,
                    token.as_deref().unwrap_or(""),
                    self.retention,
                    now,
                );
                if let Some(dirs) = dirs {
                    let _ = self.history.save(dirs);
                }
                if tls {
                    login.queue_dialog(crate::invite::Form::server(
                        bae_platform::invitation::server_addresses(self.address.trim())?,
                        project,
                        token,
                        self.join && !self.publish,
                    ));
                    return Some(None);
                }
                if self.server_only {
                    return None;
                }
                let what = if self.join {
                    ids::JOIN_HUB
                } else {
                    ids::SHARE_HUB
                };
                Some(Some((what, login.prepare((place, project, token)))))
            }
            Some(Outcome::Cancel) => Some(None),
            None if dialog::closed_by_title_bar(ctx, id) => Some(None),
            _ => None,
        }
    }

    fn endpoint(&self) -> (String, bool) {
        if self.address.trim().starts_with("wss://") {
            let first = bae_platform::invitation::server_addresses(self.address.trim())
                .and_then(|v| v.into_iter().next())
                .unwrap_or_default();
            (first, true)
        } else {
            (hub_address(&self.address), false)
        }
    }

    fn form(&mut self, ui: &mut Ui, dirs: Option<&AppDirs>, now: i64) -> Outcome {
        ui.set_width(420.);
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        let focus = !self.focused;
        self.focused = true;
        for (label, value, hint, secret) in [
            (
                tr("Address:"),
                &mut self.address,
                "192.168.1.20:7341",
                false,
            ),
            (tr("Project:"), &mut self.project, "film", false),
            (tr("Token:"), &mut self.token, "", true),
        ] {
            dialog::line(ui, dialog::CONTROL_H, |ui| {
                ui.label(label);
                dialog::at_x(ui, 80.);
                let r = ui
                    .add(
                        egui::TextEdit::singleline(value)
                            .desired_width(f32::INFINITY)
                            .hint_text(hint)
                            .password(secret)
                            .char_limit(2560)
                            .text_color(color::TEXT_STRONG),
                    )
                    .labeled(egui::WidgetType::TextEdit, label);
                if label == tr("Project:") {
                    dialog::select_on_entry(&r, value);
                } else if label == tr("Address:") {
                    if focus {
                        r.request_focus();
                    }
                    r.on_hover_text(tr(
                        "Use wss:// followed by the trusted name and up to two comma-separated addresses for this server.",
                    ));
                }
            });
            ui.add_space(4.);
        }
        let (address, tls) = self.endpoint();
        if self.join && tls {
            dialog::line(ui, dialog::CONTROL_H, |ui| {
                dialog::at_x(ui, 80.);
                bae_ui::widgets::checkbox(ui, &mut self.publish, tr("Share This Project"));
            });
        } else {
            self.publish = false;
        }
        dialog::line(ui, dialog::CONTROL_H, |ui| {
            ui.label(tr("Save history:"));
            dialog::at_x(ui, 80.);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (days, label) in [
                    (RememberDays::None, tr("Don't save")),
                    (RememberDays::Three, tr("3 days")),
                    (RememberDays::Seven, tr("7 days")),
                ] {
                    if ui.selectable_label(self.retention == days, label).clicked() {
                        self.retention = days;
                    }
                }
            });
        });
        if !self.history.entries.is_empty() {
            ui.add_space(4.);
            ui.label(
                egui::RichText::new(tr("Recent:"))
                    .small()
                    .color(color::TEXT_DIM),
            );
            ui.add_space(2.);
            let mut pick_idx = None;
            let mut remove_idx = None;
            egui::ScrollArea::vertical()
                .id_salt("hub_recent_history")
                .max_height(88.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (idx, entry) in self.history.entries.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let ttl = remaining_label(entry.expires_ms, now);
                            let label = format!("{} · {}", entry.address, entry.project);
                            let w = (ui.available_width() - 88.0).max(80.0);
                            if ui
                                .allocate_ui(egui::vec2(w, 20.0), |ui| {
                                    ui.add(
                                        egui::Button::selectable(
                                            false,
                                            egui::RichText::new(label).small(),
                                        )
                                        .truncate(),
                                    )
                                })
                                .inner
                                .clicked()
                            {
                                pick_idx = Some(idx);
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button("×")
                                        .on_hover_text(tr("Remove saved entry"))
                                        .clicked()
                                    {
                                        remove_idx = Some(idx);
                                    }
                                    ui.label(
                                        egui::RichText::new(ttl).small().color(color::TEXT_DIM),
                                    );
                                },
                            );
                        });
                    }
                });
            if let Some(idx) = pick_idx
                && let Some(entry) = self.history.entries.get(idx)
            {
                self.address = entry.address.clone();
                self.project = entry.project.clone();
                self.token = entry.token.clone();
            }
            if let Some(idx) = remove_idx {
                self.history.remove(idx);
                if let Some(dirs) = dirs {
                    let _ = self.history.save(dirs);
                }
            }
        }
        let ready = (!self.server_only || tls && !self.token.trim().is_empty())
            && Place::Hub(address.clone())
                .validate(self.project.trim())
                .is_ok();
        if !self.address.trim().is_empty() && !self.project.trim().is_empty() && !ready {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr("Check the address and project ID."),
            );
        } else if !tls
            && !self.address.trim().is_empty()
            && crate::teams::route(&address) == "My Server"
        {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr("This legacy connection is not encrypted. Use a private network."),
            );
        }
        ui.add_space(10.);
        let mut result = Outcome::None;
        dialog::line(ui, dialog::CONTROL_H, |ui| {
            if self.join && dialog::button(ui, tr("Shared Folder..."), 0.).clicked() {
                self.folder = true;
            }
            result = dialog::button_row(ui, ready, tr("Connect"), tr("Cancel"));
        });
        result
    }
}

pub(crate) const ZH: &[(&str, &str)] = &[
    ("Share on My Server", "改用服务器分享"),
    ("Connect Manually", "手动连接"),
    ("Connect Manually...", "手动连接…"),
    ("Shared Folder...", "共享文件夹…"),
    ("Share Project to Hub", "共享项目到 Hub"),
    ("Share Project to Hub...", "共享项目到 Hub..."),
    ("Address:", "地址:"),
    ("Project:", "项目:"),
    ("Token:", "令牌:"),
    ("Connect", "连接"),
    (
        "Use wss:// followed by the trusted name and up to two comma-separated addresses for this server.",
        "填写 wss:// 和受信任的域名。同一服务器还可以再填两个地址，用逗号分隔。",
    ),
    (
        "Check the address and project ID.",
        "请检查地址和工程编号。",
    ),
    (
        "This legacy connection is not encrypted. Use a private network.",
        "旧版连接未加密，请在专用网络内使用。",
    ),
    ("Save history:", "保存记录:"),
    ("Don't save", "不保存"),
    ("3 days", "3 天"),
    ("7 days", "7 天"),
    ("Recent:", "最近记录:"),
    ("{n}d left", "剩 {n} 天"),
    ("<1d left", "不足 1 天"),
    ("Remove saved entry", "删除此记录"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_history_records_expires_dedups_caps_and_removes() {
        let dir = std::env::temp_dir().join(format!("bae-hub-history-{}", Uuid::new_v4()));
        let path = dir.join(HUB_HISTORY_FILE);
        let now = 1_700_000_000_000_i64;

        let mut h = HubHistory::default();
        assert_eq!(h.retention, RememberDays::Seven);

        // RememberDays::None updates retention without storing an entry.
        h.record("192.168.1.1:7341", "skip", "tok", RememberDays::None, now);
        assert_eq!(h.retention, RememberDays::None);
        assert!(h.entries.is_empty());

        // 3-day and 7-day entries compute exact expiry timestamps.
        h.record("192.168.1.10:7341", "shotA", "t1", RememberDays::Three, now);
        h.record("192.168.1.20:7341", "shotB", "t2", RememberDays::Seven, now);
        assert_eq!(h.entries.len(), 2);
        assert_eq!(h.entries[0].project, "shotB");
        assert_eq!(h.entries[0].expires_ms, now + 7 * DAY_MS);
        assert_eq!(h.entries[1].expires_ms, now + 3 * DAY_MS);

        // Dedup moves matching (address, project) case-insensitively to front.
        h.record(
            "192.168.1.10:7341",
            "shotA",
            "t1-new",
            RememberDays::Seven,
            now + 1_000,
        );
        assert_eq!(h.entries.len(), 2);
        assert_eq!(h.entries[0].project, "shotA");
        assert_eq!(h.entries[0].token, "t1-new");

        // Cap at MAX_HUB_HISTORY (8).
        for i in 0..10 {
            h.record(
                &format!("10.0.0.{i}:7341"),
                "p",
                "",
                RememberDays::Three,
                now + i,
            );
        }
        assert_eq!(h.entries.len(), MAX_HUB_HISTORY);
        h.save_at(&path).unwrap();

        // Loading after 4 days auto-prunes 3-day entries and rewrites disk cleanly.
        let loaded = HubHistory::load_at(&path, now + 4 * DAY_MS);
        assert!(loaded.entries.is_empty());
        let raw_after = fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw_after).unwrap();
        assert_eq!(parsed["entries"].as_array().unwrap().len(), 0);

        // Single-entry removal works cleanly.
        let mut h2 = HubHistory::default();
        h2.record("a:1", "p1", "", RememberDays::Seven, now);
        h2.record("b:2", "p2", "", RememberDays::Seven, now);
        h2.remove(0);
        assert_eq!(h2.entries.len(), 1);
        assert_eq!(h2.entries[0].project, "p1");

        let _ = fs::remove_dir_all(&dir);
    }
}
