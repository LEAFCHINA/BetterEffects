//! Windows that plug-ins open though the user did not click on anything of theirs: a picture
//! while they load, a question, an error. On Windows the processes that read plug-ins and
//! draw with them run where nobody sees their windows ([`bae_platform::unseen`]), so none
//! comes over BAE's or takes the keyboard. One that stays open waits for the user, though:
//! BAE says so ([`waiting`]), and once they want to see it ([`show`]) the plug-in starts
//! again where they do.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
#[cfg(windows)]
use std::time::{Duration, Instant};

/// A plug-in that has a window open and does not go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// Its file.
    pub plugin: PathBuf,
    /// What is written in the window.
    pub says: String,
    /// It is a message box: it goes once it is answered. Another window that is open for long
    /// probably waits, too.
    pub asks: bool,
}

static ASKED: Mutex<std::collections::BTreeSet<PathBuf>> =
    Mutex::new(std::collections::BTreeSet::new());

/// A question may already have gone by the time the whole scan finishes.
pub fn asked(plugin: &Path) -> bool {
    lock(&ASKED).contains(plugin)
}

static WAITING: Mutex<Vec<(u64, Waiting)>> = Mutex::new(Vec::new());
/// The plug-ins whose next process is to be where the user is.
static SHOWN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static CHANGED: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Somebody sits at the screen: plug-ins that wait for them are waited for, and `changed` is
/// called when [`waiting`] is another list. Without this they are stopped as those that are
/// stuck.
pub fn watch(changed: impl Fn() + Send + Sync + 'static) {
    let _ = CHANGED.set(Box::new(changed));
}

/// The plug-ins that wait for the user, the first one first.
pub fn waiting() -> Vec<Waiting> {
    lock(&WAITING).iter().map(|(_, w)| w.clone()).collect()
}

/// The user wants to see the window of `plugin`, which waits for them.
pub fn show(plugin: &Path) {
    let mut shown = lock(&SHOWN);
    if !shown.iter().any(|p| p == plugin) {
        shown.push(plugin.to_owned());
    }
}

/// The HWND of what stands in for BAE's main window where nobody sees what a plug-in opens.
pub fn unseen_owner() -> usize {
    #[cfg(windows)]
    return bae_platform::unseen::owner();
    #[cfg(not(windows))]
    0
}

/// A modeless editor in the calling runner still needs Windows messages.
#[cfg(windows)]
pub fn editor_open() -> bool {
    bae_platform::unseen::window_of_tree(std::process::id(), false, &[]).is_some()
}

/// Whether the user is to see the windows of the process that starts for `plugin` now.
pub(crate) fn take_shown(plugin: &Path) -> bool {
    let mut shown = lock(&SHOWN);
    let before = shown.len();
    shown.retain(|p| p != plugin);
    shown.len() < before
}

/// When the user is to see a window that a plug-in opens where they do not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Shows {
    /// Once they say so: they are told of one that waits for them.
    #[default]
    Asked,
    /// At once: they clicked on what opened it.
    AtOnce,
}

/// A live view of the window belonging to one user action. The worker
/// watches the desktop, so painting Effect Controls never has to enumerate it.
#[derive(Clone, Default)]
pub struct Editor(std::sync::Arc<Mutex<Option<(u32, usize)>>>);

impl Editor {
    /// The runner has a visible top-level window for the current gesture.
    pub fn is_open(&self) -> bool {
        lock(&self.0).is_some()
    }

    /// Reactivate the same window on an explicit click, if it still exists.
    pub fn focus(&self) {
        #[cfg(windows)]
        {
            let current = *lock(&self.0);
            if let Some((pid, id)) = current
                && let Some(window) = bae_platform::unseen::window_of(pid, false, &[])
                && window.id == id
            {
                bae_platform::unseen::bring_forward(pid, id);
                bae_platform::unseen::keep_above_host(pid, id);
            }
        }
    }
}

/// What a runner has open while BAE waits for its answer.
#[derive(Default)]
pub(crate) struct Open {
    pub(crate) editor: Editor,
    #[cfg(windows)]
    looked: Option<Instant>,
    /// Since when it has which window open.
    #[cfg(windows)]
    since: Option<(Instant, usize)>,
    /// The windows it had open when it answered before: it does not wait in those.
    #[cfg(windows)]
    known: Vec<usize>,
    #[cfg(windows)]
    waits: Option<Waits>,
}

impl Open {
    /// Its plug-in waits for the user, as far as is known.
    pub(crate) fn any(&self) -> bool {
        #[cfg(windows)]
        return self.since.is_some();
        #[cfg(not(windows))]
        false
    }
}

#[cfg(any(windows, test))]
fn should_bring_forward(
    new: bool,
    host_pid: u32,
    runner_pid: u32,
    owner_pid: u32,
    window_id: usize,
    foreground: Option<(u32, usize)>,
) -> bool {
    if !new {
        return false;
    }
    match foreground {
        None => true,
        Some((_, front_id)) if front_id == window_id => false,
        Some((front_pid, _)) if front_pid == owner_pid => false,
        Some((front_pid, _)) if front_pid == host_pid => true,
        Some((front_pid, _)) if front_pid == runner_pid && owner_pid != runner_pid => true,
        Some(_) => false,
    }
}

#[cfg(windows)]
impl Open {
    /// How often it is looked for windows.
    const EVERY: Duration = Duration::from_millis(500);
    /// A message box waits for the user; another window that is open for longer than this
    /// probably does. (Plug-ins show their picture for a second or two.)
    const BOX: Duration = Duration::from_millis(500);
    const PICTURE: Duration = Duration::from_secs(5);

    /// The plug-in answered.
    pub(crate) fn answered(&mut self) {
        *lock(&self.editor.0) = None;
        self.known
            .extend(self.since.take().map(|(_, window)| window));
        (self.looked, self.waits) = (None, None);
    }

    /// Looks at what the process `pid` of `plugin` has open. Whether the user is to see it
    /// and does not: they said so, or as `shows` has it.
    pub(crate) fn look(&mut self, pid: u32, plugin: &Path, unseen: bool, shows: Shows) -> bool {
        use bae_platform::unseen::{bring_forward, foreground_owner, window_of_tree};
        let now = Instant::now();
        let lately = |t: Instant| now.duration_since(t) < Self::EVERY;
        if CHANGED.get().is_none() || self.looked.is_some_and(lately) {
            return false;
        }
        self.looked = Some(now);
        // A modal editor may reuse the same HWND or ask BAE for data
        // while it is open. Neither means the window has gone away.
        let clicked = !unseen && matches!(shows, Shows::AtOnce);
        let skip = if clicked { &[][..] } else { &self.known[..] };
        let Some((owner_pid, window)) = window_of_tree(pid, unseen, skip) else {
            *lock(&self.editor.0) = None;
            (self.since, self.waits) = (None, None);
            return false;
        };
        // A splash screen can be replaced directly by the editor.
        let new = self.since.is_none_or(|(_, id)| id != window.id);
        let since = self.since.map_or(now, |(since, _)| since);
        self.since = Some((since, window.id));
        if !unseen {
            if clicked {
                *lock(&self.editor.0) = Some((owner_pid, window.id));
            }
            // (One that is in front already is not put there: BAE could not take the front back
            // when the plug-in hangs, to ask about it.)
            if should_bring_forward(
                new,
                std::process::id(),
                pid,
                owner_pid,
                window.id,
                foreground_owner(),
            ) {
                bring_forward(owner_pid, window.id);
            }
            return false;
        }
        if shows == Shows::AtOnce || lock(&SHOWN).iter().any(|p| p == plugin) {
            return true;
        }
        let picture = !window.asks && now.duration_since(since) < Self::PICTURE;
        let waits = !picture && now.duration_since(since) >= Self::BOX;
        if waits && self.waits.is_none() {
            tracing::info!("{} waits for the user: {}", plugin.display(), window.says);
            self.waits = Some(Waits::begin(plugin, window.says, window.asks));
        }
        false
    }
}

/// An entry of [`WAITING`], as long as this is there.
#[cfg(windows)]
struct Waits(u64);

#[cfg(windows)]
impl Waits {
    fn begin(plugin: &Path, says: String, asks: bool) -> Self {
        static NUMBER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let waiting = Waiting {
            plugin: plugin.to_owned(),
            says,
            asks,
        };
        lock(&ASKED).insert(plugin.to_owned());
        lock(&WAITING).push((number, waiting));
        changed();
        Waits(number)
    }
}

#[cfg(windows)]
impl Drop for Waits {
    fn drop(&mut self) {
        lock(&WAITING).retain(|(number, _)| *number != self.0);
        changed();
    }
}

fn changed() {
    if let Some(changed) = CHANGED.get() {
        changed();
    }
}

#[cfg(test)]
#[test]
fn should_bring_forward_protects_child_editors_and_other_apps() {
    let (host, runner, child, other) = (100, 200, 300, 999);
    let (modal_hwnd, child_hwnd, sub_hwnd, other_hwnd) = (10, 20, 30, 90);

    // Already known window: never re-raise.
    assert!(!should_bring_forward(
        false,
        host,
        runner,
        child,
        child_hwnd,
        Some((host, other_hwnd))
    ));
    // Nobody owns foreground (splash-to-editor transition): raise.
    assert!(should_bring_forward(
        true, host, runner, child, child_hwnd, None
    ));
    // Target window is already foreground.
    assert!(!should_bring_forward(
        true,
        host,
        runner,
        child,
        child_hwnd,
        Some((child, child_hwnd))
    ));
    // Same process already foreground (e.g., Mocha's own Preferences/Export sub-dialog).
    assert!(!should_bring_forward(
        true,
        host,
        runner,
        child,
        child_hwnd,
        Some((child, sub_hwnd))
    ));
    // BAE host is foreground: raise newly opened editor or child Mocha UI.
    assert!(should_bring_forward(
        true,
        host,
        runner,
        child,
        child_hwnd,
        Some((host, other_hwnd))
    ));
    assert!(should_bring_forward(
        true,
        host,
        runner,
        runner,
        modal_hwnd,
        Some((host, other_hwnd))
    ));
    // Runner's modal is foreground while child Mocha UI opened behind it: raise child Mocha.
    assert!(should_bring_forward(
        true,
        host,
        runner,
        child,
        child_hwnd,
        Some((runner, modal_hwnd))
    ));
    // Child Mocha is foreground while runner modal was picked: never steal focus from Mocha.
    assert!(!should_bring_forward(
        true,
        host,
        runner,
        runner,
        modal_hwnd,
        Some((child, child_hwnd))
    ));
    // Unrelated user app is foreground: never steal focus.
    assert!(!should_bring_forward(
        true,
        host,
        runner,
        child,
        child_hwnd,
        Some((other, other_hwnd))
    ));
    assert!(!should_bring_forward(
        true,
        host,
        runner,
        runner,
        modal_hwnd,
        Some((other, other_hwnd))
    ));
}

#[cfg(all(test, windows))]
#[test]
fn startup_remembers_the_question_after_the_window_is_gone() {
    let path = Path::new("startup/Question.aex");
    let question = Waits::begin(path, "Missing component".to_owned(), true);
    assert!(waiting().iter().any(|w| w.plugin == path));
    drop(question);
    assert!(!waiting().iter().any(|w| w.plugin == path));
    assert!(asked(path));
    assert!(!asked(Path::new("other/Question.aex")));
}

/// Host UI changes. Runners send only the part that changed.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Panel {
    /// Replace the lines in Info.
    Lines(Vec<String>),
    /// Continue the last line, including text from a preceding command.
    Append(String),
    /// Straight RGBA sample.
    Sample([u8; 4]),
    /// Paint front/back (0,1), Character fill/stroke (2,3) as RGBA.
    Palette(u8, [f64; 4]),
}

/// Coalesce writes from different callbacks before a panel's next frame.
#[derive(Default)]
pub struct Notices {
    /// Replacement text, if any.
    pub lines: Option<Vec<String>>,
    /// Text following the previous message.
    pub suffix: String,
    /// Last change to the swatch.
    pub sample: Option<[u8; 4]>,
    /// Latest change to each of the four swatches, independently.
    pub palette: [Option<[f64; 4]>; 4],
}

impl Notices {
    fn record(&mut self, update: Panel) {
        match update {
            Panel::Lines(lines) => {
                self.lines = Some(lines);
                self.suffix.clear();
            }
            Panel::Append(text) => self.suffix.push_str(&text),
            Panel::Sample(sample) => self.sample = Some(sample),
            Panel::Palette(slot, rgba) => {
                if let Some(value) = self.palette.get_mut(usize::from(slot))
                    && rgba.iter().all(|n| n.is_finite())
                {
                    *value = Some(rgba);
                }
            }
        }
    }
}

static NOTICES: Mutex<Option<Notices>> = Mutex::new(None);
static UNREAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn post(update: Panel) {
    lock(&NOTICES).get_or_insert_default().record(update);
    if !UNREAD.swap(true, std::sync::atomic::Ordering::Release) {
        changed();
    }
}

/// UI thread only. No queue allocation or locking in the absence of requests.
pub fn notices() -> Option<Notices> {
    use std::sync::atomic::Ordering;
    if !UNREAD.load(Ordering::Acquire) {
        return None;
    }
    let mut pending = lock(&NOTICES);
    UNREAD.store(false, Ordering::Release);
    pending.take()
}

#[test]
fn info_messages_cross_the_wire_in_command_order() {
    let mut state = Notices::default();
    for change in [
        Panel::Append("old".into()),
        Panel::Lines(vec!["first".into(), "second".into()]),
        Panel::Append("!".into()),
        Panel::Sample([1, 2, 3, 255]),
        Panel::Append("?".into()),
    ] {
        let wire = serde_json::to_string(&crate::general::Question::Panel(change)).unwrap();
        let crate::general::Question::Panel(change) = serde_json::from_str(&wire).unwrap() else {
            panic!("not a panel update")
        };
        state.record(change);
    }
    assert_eq!(state.lines.unwrap(), ["first", "second"]);
    assert_eq!(state.suffix, "!?");
    assert_eq!(state.sample, Some([1, 2, 3, 255]));
}

/// One progress dialog. Only its owner may update or dispose it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Progress {
    /// Begin a command with the plug-in's title and optional cancel label.
    Begin(u64, String, String, bool),
    /// Percentage, or no fixed total.
    Tick(u64, Option<u8>),
    /// The plug-in has finished.
    End(u64),
    /// Poll the cancel button without reporting any progress.
    Poll(u64),
}

/// The most recently opened progress dialog still alive.
#[derive(Clone, Debug)]
pub struct Work {
    /// Unique in the host, including across runner restarts.
    pub id: u64,
    /// Text provided by the plug-in.
    pub title: String,
    /// The plug-in may supply a localized button label.
    pub cancel: String,
    /// None while there is no fixed total.
    pub percent: Option<u8>,
    /// The user cancelled, but the plug-in is still cleaning up.
    pub cancelled: bool,
    owner: (u32, u64),
}

static WORK: Mutex<Vec<Work>> = Mutex::new(Vec::new());

/// The dialog on top.
pub fn work() -> Option<Work> {
    lock(&WORK).last().cloned()
}

/// A stale click must never cancel the next job.
pub fn cancel(id: u64) {
    let mut list = lock(&WORK);
    let Some(top) = list.last_mut().filter(|w| w.id == id && !w.cancelled) else {
        return;
    };
    top.cancelled = true;
    drop(list);
    changed();
}

pub(crate) fn finished(pid: u32) {
    let mut list = lock(&WORK);
    let n = list.len();
    list.retain(|w| w.owner.0 != pid);
    if n != list.len() {
        drop(list);
        changed();
    }
}

pub(crate) fn update(pid: u32, op: Progress) -> crate::general::Answer {
    use crate::general::Answer;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let mut list = lock(&WORK);
    match op {
        Progress::Begin(key, title, cancel, endless) => list.push(Work {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            title,
            cancel,
            percent: (!endless).then_some(0),
            cancelled: false,
            owner: (pid, key),
        }),
        Progress::Tick(key, percent) => {
            let Some(work) = list.iter_mut().find(|w| w.owner == (pid, key)) else {
                return Answer::Noted;
            };
            if work.cancelled {
                return Answer::Cancelled;
            }
            if percent == work.percent {
                return Answer::Noted;
            }
            work.percent = percent;
        }
        Progress::Poll(key) => {
            return if list.iter().any(|w| w.owner == (pid, key) && w.cancelled) {
                Answer::Cancelled
            } else {
                Answer::Noted
            };
        }
        Progress::End(key) => list.retain(|w| w.owner != (pid, key)),
    }
    drop(list);
    changed();
    Answer::Noted
}

static REFRESH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    static CONTROL_INPUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A control painting its own input must not schedule its next paint.
/// Runner replies are handled on the thread waiting for that render.
/// A viewer on another thread can still request a refresh at any time.
pub fn control_input<T>(read: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            CONTROL_INPUT.set(self.0);
        }
    }
    let _restore = Restore(CONTROL_INPUT.replace(true));
    read()
}

/// Several frames may finish before the next panel draw. Wake the UI once.
pub(crate) fn request_refresh() {
    if !CONTROL_INPUT.get() && !REFRESH.swap(true, std::sync::atomic::Ordering::Relaxed) {
        changed();
    }
}

/// Called by the first active custom control, never by an idle project.
pub fn take_refresh() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    REFRESH.load(Relaxed) && REFRESH.swap(false, Relaxed)
}

#[test]
fn repainting_a_control_that_fetches_frames_stops_on_an_idle_project() {
    assert!(!take_refresh());
    request_refresh();
    request_refresh();
    // Every render asks for another draw, including the frame that the
    // control checks out during DRAW. Stop a regression at a finite bound.
    let mut draws = 0;
    while draws < 8 && take_refresh() {
        draws += 1;
        control_input(|| {
            control_input(request_refresh);
            request_refresh();
        });
    }
    assert_eq!(draws, 1);
    assert!(!take_refresh());

    control_input(|| std::thread::spawn(request_refresh).join().unwrap());
    assert!(take_refresh());
    request_refresh();
    assert!(take_refresh());
    assert!(!take_refresh());
}

#[test]
fn cancelling_the_last_job_leaves_the_previous_and_the_next_alone() {
    use crate::general::Answer;
    let begin = |pid| {
        update(
            pid,
            Progress::Begin(1, "Analysis".into(), String::new(), false),
        )
    };
    let tick = |pid| update(pid, Progress::Tick(1, Some(50)));
    assert_eq!(begin(41), Answer::Noted);
    assert_eq!(tick(41), Answer::Noted);
    let first = work().unwrap();
    assert_eq!(first.percent, Some(50));
    assert_eq!(begin(42), Answer::Noted);
    let top = work().unwrap();
    cancel(first.id);
    assert_eq!(tick(42), Answer::Noted);
    cancel(top.id);
    assert_eq!(update(42, Progress::Poll(1)), Answer::Cancelled);
    assert_eq!(update(41, Progress::Poll(1)), Answer::Noted);
    assert_eq!(work().unwrap().percent, Some(50));
    assert_eq!(tick(42), Answer::Cancelled);
    assert_eq!(update(42, Progress::End(1)), Answer::Noted);
    assert_eq!(work().unwrap().id, first.id);
    assert_eq!(tick(41), Answer::Noted);
    assert_eq!(begin(42), Answer::Noted);
    cancel(top.id);
    assert_eq!(tick(42), Answer::Noted);
    finished(42);
    assert_eq!(work().unwrap().id, first.id);
    update(41, Progress::Begin(2, "Scan".into(), "Stop".into(), true));
    assert_eq!(update(41, Progress::Tick(2, None)), Answer::Noted);
    assert_eq!(work().unwrap().percent, None);
    assert_eq!(work().unwrap().cancel, "Stop");
    update(41, Progress::End(2));
    assert_eq!(work().unwrap().id, first.id);
    update(41, Progress::End(1));
    assert!(work().is_none());
}

#[test]
fn palette_slots_coalesce_without_overwriting_other_colors() {
    let mut pending = Notices::default();
    for slot in 0..4 {
        pending.record(Panel::Palette(slot, [0., 0., 0., 0.]));
        pending.record(Panel::Palette(slot, [f64::from(slot), 0.2, 0.3, 1.]));
    }
    pending.record(Panel::Palette(4, [1.; 4]));
    pending.record(Panel::Palette(3, [f64::NAN; 4]));
    for (i, color) in pending.palette.into_iter().enumerate() {
        assert_eq!(color, Some([i as f64, 0.2, 0.3, 1.]));
    }
}

type Toolbar = Box<dyn Fn(Option<u8>) -> Option<u8> + Send + Sync>;
static TOOLBAR: Mutex<Option<Toolbar>> = Mutex::new(None);

/// Connect the active toolbar without polling it on every frame.
pub fn install_toolbar(toolbar: impl Fn(Option<u8>) -> Option<u8> + Send + Sync + 'static) {
    *lock(&TOOLBAR) = Some(Box::new(toolbar));
}

pub(crate) fn tool(id: Option<u8>) -> Option<u8> {
    let current = lock(&TOOLBAR).as_ref()?(id)?;
    if id.is_some() {
        changed();
    }
    Some(current)
}
