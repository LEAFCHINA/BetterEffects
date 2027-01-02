//! Windows: programs whose windows nobody is to see (plug-ins open some whenever they like).
//! They run on a desktop of BAE's own that is never shown: what they and all they start
//! open is there, and Windows gives no window there the keyboard or the front of the
//! user's.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{
    CloseHandle, FILETIME, GENERIC_ALL, HANDLE, HANDLE_FLAG_INHERIT, HWND, INVALID_HANDLE_VALUE,
    LPARAM, RECT, SetHandleInformation,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CreateDesktopW, EnumDesktopWindows, SetThreadDesktop,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetProcessTimes,
    InitializeProcThreadAttributeList, OpenProcess, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DispatchMessageW, EnumChildWindows, GetClassNameW,
    GetForegroundWindow, GetMessageW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, MSG, SetForegroundWindow, WS_OVERLAPPEDWINDOW,
};
use windows_sys::core::BOOL;

use crate::process::{Helper, Window};

/// The desktop, open for as long as BAE runs, and its name. None: Windows gives no more.
fn desktop() -> Option<(HANDLE, &'static [u16])> {
    static DESKTOP: OnceLock<Option<(usize, Vec<u16>)>> = OnceLock::new();
    let desktop = DESKTOP.get_or_init(|| {
        let name = format!("bae-unseen-{}\0", std::process::id());
        let name: Vec<u16> = name.encode_utf16().collect();
        // SAFETY: a name that ends with 0; all else is as Windows has it.
        let desktop =
            unsafe { CreateDesktopW(name.as_ptr(), null(), null(), 0, GENERIC_ALL, null()) };
        if desktop.is_null() {
            let why = io::Error::last_os_error();
            tracing::warn!("plug-ins' windows are seen: no desktop for them: {why}");
            return None;
        }
        Some((desktop as usize, name))
    });
    let (desktop, name) = desktop.as_ref()?;
    Some((*desktop as HANDLE, name))
}

/// What stands in for BAE's main window on that desktop (its HWND; 0: there is none): a window
/// there cannot belong to one of the user's. It never shows, not even there.
pub fn owner() -> usize {
    static OWNER: OnceLock<usize> = OnceLock::new();
    *OWNER.get_or_init(|| {
        let (made, window) = std::sync::mpsc::channel();
        let began = std::thread::Builder::new()
            .name("bae-unseen".into())
            .spawn(move || {
                let Some((desktop, _)) = desktop() else {
                    return;
                };
                let (class, title) = (
                    windows_sys::core::w!("STATIC"),
                    windows_sys::core::w!("BAE"),
                );
                let (none, style) = (null_mut(), WS_OVERLAPPEDWINDOW);
                // SAFETY: a thread without windows yet; then a window of a class of the
                // system's, and its messages for as long as BAE runs.
                unsafe {
                    if SetThreadDesktop(desktop) == 0 {
                        return;
                    }
                    let window = CreateWindowExW(
                        0,
                        class,
                        title,
                        style,
                        0,
                        0,
                        1920,
                        1080,
                        none,
                        none,
                        none,
                        null(),
                    );
                    let _ = made.send(window as usize);
                    let mut message: MSG = std::mem::zeroed();
                    while GetMessageW(&mut message, none, 0, 0) > 0 {
                        DispatchMessageW(&message);
                    }
                }
            });
        began.ok().and_then(|_| window.recv().ok()).unwrap_or(0)
    })
}

/// A program that was started, and the other ends of its input and its two outputs.
pub struct Started {
    pub process: Helper,
    pub stdin: File,
    pub stdout: File,
    pub stderr: File,
    /// Its windows are on the desktop nobody sees.
    pub unseen: bool,
}

/// Binds `process` and any child processes it spawns to a job closed with the returned handle.
/// Returns `None` if Windows refuses to create, configure, or assign the job.
fn create_kill_on_close_job(process: HANDLE) -> Option<OwnedHandle> {
    // SAFETY: `CreateJobObjectW` returns null on failure; `SetInformationJobObject` receives the
    // exact struct type and size for `JobObjectExtendedLimitInformation`.
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            tracing::warn!(
                "could not create job object: {}",
                io::Error::last_os_error()
            );
            return None;
        }
        let job = OwnedHandle::from_raw_handle(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            tracing::warn!(
                "could not configure job object: {}",
                io::Error::last_os_error()
            );
            return None;
        }
        if AssignProcessToJobObject(job.as_raw_handle(), process) == 0 {
            tracing::warn!(
                "could not assign unseen process to job object: {}",
                io::Error::last_os_error()
            );
            return None;
        }
        Some(job)
    }
}

/// Starts `program`, without a console and with the variables `set` besides BAE's own, on the
/// desktop nobody sees if it is to be `unseen`.
pub fn start(program: &Path, set: &[(&str, &str)], unseen: bool) -> io::Result<Started> {
    let (its_input, stdin) = io::pipe()?;
    let (stdout, its_output) = io::pipe()?;
    let (stderr, its_errors) = io::pipe()?;
    let its = [
        OwnedHandle::from(its_input),
        OwnedHandle::from(its_output),
        OwnedHandle::from(its_errors),
    ];
    let handles = its.each_ref().map(|h| h.as_raw_handle());
    let mut line: Vec<u16> = "\"".encode_utf16().collect();
    line.extend(program.as_os_str().encode_wide());
    line.extend("\"\0".encode_utf16());
    let set = (!set.is_empty()).then(|| environment(set));
    let desktop = unseen.then(desktop).flatten();
    // SAFETY: a list of its own size with the three handles, which outlive it; strings that
    // end with 0; the process and its thread are closed once.
    unsafe {
        for handle in handles {
            if SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let mut size = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
        let mut list = vec![0_u64; size.div_ceil(8)];
        let list = list.as_mut_ptr().cast();
        // (No other handle that can be inherited at the moment goes along.)
        if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0
            || UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(&handles),
                null_mut(),
                null(),
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut start: STARTUPINFOEXW = std::mem::zeroed();
        start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            start.StartupInfo.hStdInput,
            start.StartupInfo.hStdOutput,
            start.StartupInfo.hStdError,
        ] = handles;
        if let Some((_, name)) = desktop {
            // (It is not written to.)
            start.StartupInfo.lpDesktop = name.as_ptr().cast_mut();
        }
        start.lpAttributeList = list;
        let mut it: PROCESS_INFORMATION = std::mem::zeroed();
        let flags = CREATE_NO_WINDOW
            | CREATE_UNICODE_ENVIRONMENT
            | EXTENDED_STARTUPINFO_PRESENT
            | if unseen { CREATE_SUSPENDED } else { 0 };
        let started = CreateProcessW(
            null(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            flags,
            set.as_ref().map_or(null(), |s| s.as_ptr().cast()),
            null(),
            (&raw const start).cast(),
            &mut it,
        );
        let why = io::Error::last_os_error();
        DeleteProcThreadAttributeList(list);
        if started == 0 {
            return Err(why);
        }
        let process = OwnedHandle::from_raw_handle(it.hProcess);
        let thread = OwnedHandle::from_raw_handle(it.hThread);
        let job = unseen
            .then(|| create_kill_on_close_job(process.as_raw_handle()))
            .flatten();
        if unseen {
            // Always resume even if job assignment failed.
            let resumed = ResumeThread(thread.as_raw_handle());
            if resumed == u32::MAX {
                let why = io::Error::last_os_error();
                let _ = TerminateProcess(process.as_raw_handle(), 1);
                return Err(why);
            }
        }
        drop(thread);
        Ok(Started {
            process: Helper::new(process, job, it.dwProcessId),
            stdin: OwnedHandle::from(stdin).into(),
            stdout: OwnedHandle::from(stdout).into(),
            stderr: OwnedHandle::from(stderr).into(),
            unseen: desktop.is_some(),
        })
    }
}

/// BAE's variables with `set` in place of those of the same name, as a process gets them.
fn environment(set: &[(&str, &str)]) -> Vec<u16> {
    let is_set = |name: &OsStr| set.iter().any(|(n, _)| name.eq_ignore_ascii_case(n));
    let mut all = Vec::new();
    let mut add = |name: &OsStr, value: &OsStr| {
        all.extend(name.encode_wide());
        all.push(u16::from(b'='));
        all.extend(value.encode_wide().chain([0]));
    };
    for (name, value) in std::env::vars_os().filter(|(name, _)| !is_set(name)) {
        add(&name, &value);
    }
    for (name, value) in set {
        add(name.as_ref(), value.as_ref());
    }
    all.push(0);
    all
}

/// The largest window owned by any process in `pids`, on the desktop nobody sees (`unseen`) or
/// on the user's, besides those of `but` ([`Window::id`]), returning `(owner_pid, window)`.
fn window_in_pids(pids: &[u32], unseen: bool, but: &[usize]) -> Option<(u32, Window)> {
    struct Search<'a> {
        pids: &'a [u32],
        but: &'a [usize],
        found: Option<(i64, u32, HWND)>,
    }
    unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: the search below; a window the system just named.
        unsafe {
            let search = &mut *(search as *mut Search<'_>);
            let (mut pid, mut place): (u32, RECT) = (0, std::mem::zeroed());
            GetWindowThreadProcessId(window, &mut pid);
            if search.pids.contains(&pid)
                && !search.but.contains(&(window as usize))
                && IsWindowVisible(window) != 0
                && GetWindowRect(window, &mut place) != 0
            {
                let (width, height) = (place.right - place.left, place.bottom - place.top);
                let area = i64::from(width) * i64::from(height);
                if area > search.found.map_or(LEAST, |(area, _, _)| area) {
                    // The input indicator can outlive an editor in its process.
                    // It must never become the target of a return-to-editor click.
                    let mut class = [0_u16; 64];
                    let len = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
                    let name = &class[..len.max(0) as usize];
                    if name
                        .iter()
                        .copied()
                        .eq("UAC_InputIndicatorOverlayWnd".encode_utf16())
                        || name
                            .iter()
                            .copied()
                            .eq("UAC Input Indicator".encode_utf16())
                    {
                        return 1;
                    }
                    search.found = Some((area, pid, window));
                }
            }
        }
        1
    }
    let desktop = match unseen {
        true => desktop()?.0,
        false => null_mut(),
    };
    let mut search = Search {
        pids,
        but,
        found: None,
    };
    // SAFETY: the callback gets the search, which outlives the call.
    unsafe { EnumDesktopWindows(desktop, Some(look), (&raw mut search) as LPARAM) };
    let (_, owner_pid, window) = search.found?;
    let mut class = [0_u16; 16];
    // SAFETY: writes at most the length of `class`.
    let length = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
    Some((
        owner_pid,
        Window {
            id: window as usize,
            says: says(window),
            // The class of every message box.
            asks: String::from_utf16_lossy(&class[..length.max(0) as usize]) == "#32770",
        },
    ))
}

fn process_creation_time(pid: u32) -> Option<u64> {
    // SAFETY: opens a read-only handle and closes it on every path.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut creation: FILETIME = std::mem::zeroed();
        let mut exit: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
        CloseHandle(handle);
        (ok != 0)
            .then(|| (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    }
}

fn process_tree(root: u32) -> Vec<u32> {
    if root == 0 {
        return Vec::new();
    }
    let mut entries = Vec::new();
    // SAFETY: snapshot handle is checked against `INVALID_HANDLE_VALUE` and always closed.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return vec![root];
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut has_entry = Process32FirstW(snapshot, &mut entry);
        while has_entry != 0 {
            if entry.th32ProcessID != 0 {
                entries.push((entry.th32ProcessID, entry.th32ParentProcessID));
            }
            has_entry = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    let mut tree = vec![root];
    let mut visited = std::collections::HashSet::from([root]);
    let mut times = std::collections::HashMap::new();
    let mut time_of = |pid: u32| -> Option<u64> {
        *times
            .entry(pid)
            .or_insert_with(|| process_creation_time(pid))
    };
    let mut cursor = 0;
    while cursor < tree.len() {
        let parent = tree[cursor];
        cursor += 1;
        let parent_time = time_of(parent);
        for &(child, child_parent) in &entries {
            if child_parent != parent || visited.contains(&child) {
                continue;
            }
            // Skip unrelated older processes that happen to match a recycled parent PID.
            if let (Some(pt), Some(ct)) = (parent_time, time_of(child))
                && ct < pt
            {
                continue;
            }
            visited.insert(child);
            tree.push(child);
        }
    }
    tree
}

/// The largest window the process `pid` has open, on the desktop nobody sees (`unseen`) or
/// on the user's, besides those of `but` ([`Window::id`]).
pub fn window_of(pid: u32, unseen: bool, but: &[usize]) -> Option<Window> {
    window_in_pids(&[pid], unseen, but).map(|(_, window)| window)
}

/// The largest window owned by `pid` or any descendant process it spawned, returning
/// `(owner_pid, window)`.
pub fn window_of_tree(pid: u32, unseen: bool, but: &[usize]) -> Option<(u32, Window)> {
    window_in_pids(&process_tree(pid), unseen, but)
}

/// Smaller ones, in pixels, are nothing to answer (some programs keep one of a pixel).
const LEAST: i64 = 2000;

fn text(window: HWND) -> String {
    let mut text = [0_u16; 512];
    // SAFETY: writes at most the length of `text`. (Of another program's window Windows gives
    // the text it knows, and asks nobody.)
    let length = unsafe { GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32) };
    let text = String::from_utf16_lossy(&text[..length.max(0) as usize]);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What is written in `window`: its title, and the longest text in it (a message).
fn says(window: HWND) -> String {
    unsafe extern "system" fn child(window: HWND, longest: LPARAM) -> BOOL {
        let text = text(window);
        // SAFETY: the text below.
        let longest = unsafe { &mut *(longest as *mut String) };
        if text.len() > longest.len() {
            *longest = text;
        }
        1
    }
    let (title, mut longest) = (text(window), String::new());
    // SAFETY: the callback gets the text, which outlives the call.
    unsafe { EnumChildWindows(window, Some(child), (&raw mut longest) as LPARAM) };
    match (title.is_empty(), longest.is_empty()) {
        (_, true) => title,
        (true, _) => longest,
        _ => format!("{title}: {longest}"),
    }
}

/// Whether `window` is the one in front.
pub fn is_in_front(window: usize) -> bool {
    // SAFETY: gives a window or null.
    unsafe { GetForegroundWindow() as usize == window }
}

/// The owning process id and HWND of the current foreground window, if any.
pub fn foreground_owner() -> Option<(u32, usize)> {
    // SAFETY: `GetForegroundWindow` returns null or a window handle; `GetWindowThreadProcessId`
    // writes the owning process id.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        Some((pid, hwnd as usize))
    }
}

/// Puts `window` of the process `pid`, on the user's desktop, before BAE's, which has to be
/// the one in front: no other may do that.
pub fn bring_forward(pid: u32, window: usize) {
    // SAFETY: a process id, and a window that may be gone.
    unsafe {
        AllowSetForegroundWindow(pid);
        SetForegroundWindow(window as HWND);
    }
}

/// A plug-in can use its own hidden owner. When BAE covers such an editor,
/// raise it without taking the keyboard from BAE or another application.
pub fn keep_above_host(pid: u32, window: usize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, HWND_TOP, IsIconic, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SetWindowPos,
    };
    // SAFETY: Windows checks both handles. Never change an unrelated window
    // if the editor was closed and its handle reused.
    unsafe {
        let (mut front, mut owner) = (0, 0);
        let editor = window as HWND;
        GetWindowThreadProcessId(GetForegroundWindow(), &mut front);
        GetWindowThreadProcessId(editor, &mut owner);
        if front == std::process::id() && owner == pid && IsIconic(editor) == 0 {
            SetWindowPos(
                editor,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn powershell() -> std::path::PathBuf {
        let root = std::env::var_os("SystemRoot").unwrap();
        Path::new(&root).join("System32/WindowsPowerShell/v1.0/powershell.exe")
    }

    /// It gets its input, BAE's variables and the ones set for it, and says when it ends.
    /// (`cmd` takes a slash in its own path for a switch.)
    #[test]
    fn a_program_starts_with_its_pipes_and_variables() {
        for unseen in [true, false] {
            let program =
                Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
            let set = [("BAE_UNSEEN_TEST", "it is"), ("path", "elsewhere")];
            let mut it = start(&program, &set, unseen).unwrap();
            assert_eq!(it.unseen, unseen);
            assert!(it.process.try_wait().unwrap().is_none());
            let (total, largest) = crate::process::helper_commit();
            assert!(total >= largest && largest > 0);
            let ask = b"echo %BAE_UNSEEN_TEST% %PATH% %SystemRoot%\r\nexit 7\r\n";
            it.stdin.write_all(ask).unwrap();
            let mut said = String::new();
            it.stdout.read_to_string(&mut said).unwrap();
            let root = std::env::var("SystemRoot").unwrap();
            assert!(said.contains(&format!("it is elsewhere {root}")), "{said}");
            assert_eq!(it.process.wait().unwrap().code(), Some(7));
            assert_eq!(it.process.try_wait().unwrap().unwrap().code(), Some(7));
        }
    }

    #[test]
    fn a_window_stands_in_for_the_main_one() {
        let window = owner();
        // SAFETY: looks at any handle.
        let there =
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(window as HWND) };
        assert!(window != 0 && there != 0);
        assert_eq!(owner(), window);
        assert_eq!(window_of(std::process::id(), true, &[]), None, "it shows");
    }

    /// Its windows are found where they are, with what they say, and only there.
    #[test]
    fn windows_nobody_sees_are_found() {
        let mut it = start(&powershell(), &[], true).unwrap();
        let ask = "Add-Type -A PresentationFramework\r\n\
            [Windows.MessageBox]::Show('Is it all right?', 'A question')\r\n";
        it.stdin.write_all(ask.as_bytes()).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let found = loop {
            if let Some(found) = window_of(it.process.id(), true, &[]) {
                break found;
            }
            assert!(std::time::Instant::now() < end, "no window");
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        assert!(found.asks, "{found:?}");
        assert_eq!(found.says, "A question: Is it all right?");
        assert_eq!(window_of(it.process.id(), false, &[]), None);
        assert_eq!(window_of(it.process.id(), true, &[found.id]), None);
        it.process.kill().unwrap();
        it.process.wait().unwrap();
        assert_eq!(window_of(it.process.id(), true, &[]), None);
    }

    #[test]
    fn unseen_process_job_cleans_up_spawned_child_tree() {
        use std::io::{BufRead, BufReader};
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };

        let spawn_child = |via_kill: bool| {
            let mut it = start(&powershell(), &[], true).unwrap();
            let ask = format!(
                "$p = Start-Process -FilePath '{}' -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 60' -PassThru\r\n\
                 Write-Output \"CHILD_PID=$($p.Id)\"\r\n\
                 Start-Sleep -Seconds 60\r\n",
                powershell().display()
            );
            it.stdin.write_all(ask.as_bytes()).unwrap();
            let mut reader = BufReader::new(it.stdout);
            let child_pid = loop {
                let mut line = Vec::new();
                let read = reader.read_until(b'\n', &mut line).unwrap();
                assert!(read > 0, "powershell exited before printing CHILD_PID");
                let text = String::from_utf8_lossy(&line);
                if let Some(pid) = text.trim().strip_prefix("CHILD_PID=") {
                    break pid.parse::<u32>().unwrap();
                }
            };
            // SAFETY: open only to wait for termination; closed before returning.
            let child_handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, child_pid) };
            assert!(
                !child_handle.is_null(),
                "grandchild {child_pid} not running"
            );
            if via_kill {
                it.process.kill().unwrap();
                it.process.wait().unwrap();
            } else {
                drop(it.process);
            }
            // SAFETY: `child_handle` is a valid synchronization handle.
            let wait = unsafe { WaitForSingleObject(child_handle, 5_000) };
            // SAFETY: closes the handle acquired above.
            unsafe { CloseHandle(child_handle) };
            assert_eq!(
                wait, WAIT_OBJECT_0,
                "grandchild {child_pid} survived (via_kill={via_kill})"
            );
        };

        spawn_child(true);
        spawn_child(false);
    }

    #[test]
    fn process_tree_handles_missing_and_zero_pids() {
        assert!(process_tree(0).is_empty());
        assert_eq!(process_tree(u32::MAX), vec![u32::MAX]);
    }

    #[test]
    fn window_of_tree_finds_grandchild_window_on_unseen_desktop() {
        use std::io::{BufRead, BufReader};

        let mut it = start(&powershell(), &[], true).unwrap();
        let ask = format!(
            "$cmd = \"Add-Type -A PresentationFramework; [Windows.MessageBox]::Show('From grandchild', 'Tree test')\"\r\n\
             $p = Start-Process -FilePath '{}' -ArgumentList '-NoProfile','-Sta','-Command',$cmd -PassThru\r\n\
             Write-Output \"CHILD_PID=$($p.Id)\"\r\n\
             Start-Sleep -Seconds 60\r\n",
            powershell().display()
        );
        it.stdin.write_all(ask.as_bytes()).unwrap();
        let mut reader = BufReader::new(it.stdout);
        let child_pid = loop {
            let mut line = Vec::new();
            let read = reader.read_until(b'\n', &mut line).unwrap();
            assert!(read > 0, "powershell exited before printing CHILD_PID");
            let text = String::from_utf8_lossy(&line);
            if let Some(pid) = text.trim().strip_prefix("CHILD_PID=") {
                break pid.parse::<u32>().unwrap();
            }
        };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let (owner_pid, found) = loop {
            if let Some(found) = window_of_tree(it.process.id(), true, &[]) {
                break found;
            }
            assert!(std::time::Instant::now() < end, "no grandchild window");
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        assert_eq!(owner_pid, child_pid);
        assert_ne!(owner_pid, it.process.id());
        assert!(found.asks, "{found:?}");
        assert_eq!(found.says, "Tree test: From grandchild");
        assert_eq!(window_of(it.process.id(), true, &[]), None);
        it.process.kill().unwrap();
        it.process.wait().unwrap();
        assert_eq!(window_of_tree(it.process.id(), true, &[]), None);
    }
}
