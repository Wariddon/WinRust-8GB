//! Per-executable opt-in for the interactive launcher. Never run in rs --serve.
use std::{
    collections::HashMap,
    fs,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::*, Threading::*},
    UI::WindowsAndMessaging::*,
};

#[cfg(test)]
#[path = "policy_ab.rs"]
mod tests;

// The state object requires both rights, even for a suspend-only transition.
const SLEEP_RIGHTS: u32 = PROCESS_SET_INFORMATION | PROCESS_SUSPEND_RESUME;
const IDLE: Duration = Duration::from_secs(600);
const REST: Duration = Duration::from_secs(3);
const CHECK: Duration = Duration::from_millis(120);
const FOCUS_SLICE: Duration = Duration::from_millis(750);
const AWAKE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule { Sleep, Focus }

fn parse(line: &str) -> Option<(PathBuf, Rule)> {
    let (kind, path) = line.trim().split_once('|')?;
    let rule = match kind {
        "sleep" => Rule::Sleep,
        "focus" => Rule::Focus,
        _ => return None,
    };
    let path = PathBuf::from(path.trim());
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let text = path.to_str()?.to_ascii_lowercase();
    if !path.is_absolute() || text.as_bytes().get(1) != Some(&b':')
        || text.contains(['*', '?']) || text.contains(r"\windows\") || !name.ends_with(".exe")
        || ["winrust", "vpn", "discord", "telegram", "teams", "slack", "zoom", "webex",
            "chrome", "firefox", "msedge", "brave", "opera", "browser", "signal", "whatsapp",
            "download", "torrent", "transfer", "steam", "spotify", "obs64", "vlc", "cargo",
            "rustc", "build", "codex", "opencode", "chatgpt", "powershell", "terminal",
            "explorer", "service", "security", "antivirus", "onedrive", "dropbox", "backup"]
            .iter().any(|part| name.contains(part))
        || matches!(name.as_str(), "rs.exe" | "rs-launcher.exe" | "code.exe" | "node.exe" | "git.exe" | "python.exe" | "java.exe" | "cmd.exe")
    {
        return None;
    }
    Some((path, rule))
}

fn rules(file: &Path) -> HashMap<PathBuf, Rule> {
    let Ok(text) = fs::read_to_string(file) else { return HashMap::new() };
    text.lines().filter_map(parse).take(32).collect()
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0); }
    }
}

impl Handle {
    fn open(pid: u32, right: u32) -> Option<Self> {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | right, 0, pid) };
        if h.is_null() { None } else { Some(Self(h)) }
    }

    fn path(&self) -> Option<PathBuf> {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(self.0, 0, buf.as_mut_ptr(), &mut len) } == 0 {
            return None;
        }
        Some(std::ffi::OsString::from_wide(&buf[..len as usize]).into())
    }

    fn usage(&self) -> Option<Usage> {
        use super::load::ticks;
        let [mut birth, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
        let mut io = IO_COUNTERS::default();
        unsafe {
            if GetProcessTimes(self.0, &mut birth, &mut exit, &mut kernel, &mut user) == 0
                || GetProcessIoCounters(self.0, &mut io) == 0 || ticks(exit) != 0 {
                return None;
            }
        }
        Some(Usage { birth: ticks(birth), cpu: ticks(kernel) + ticks(user),
            io: io.ReadTransferCount.saturating_add(io.WriteTransferCount) })
    }
}

#[derive(Clone, Copy)]
struct Usage { birth: u64, cpu: u64, io: u64 }

impl Usage {
    fn quiet_since(self, old: Self) -> bool {
        self.birth == old.birth && self.cpu.wrapping_sub(old.cpu) <= 500_000
            && self.io.wrapping_sub(old.io) <= 16 * 1024
    }
}

// Use a process state object so closing the last handle releases *our*
// suspension, including if the launcher dies. No legacy SuspendProcess fallback.
fn suspend(process: &Handle) -> Option<Handle> {
    use std::ffi::c_void;
    type Create = unsafe extern "system" fn(*mut HANDLE, u32, *const c_void, HANDLE, u32) -> i32;
    type Change = unsafe extern "system" fn(HANDLE, HANDLE, i32, *mut c_void, usize, u32) -> i32;
    unsafe {
        let library = GetModuleHandleW(windows_sys::w!("ntdll.dll"));
        if library.is_null() { return None; }
        let create: Create = std::mem::transmute(GetProcAddress(library, c"NtCreateProcessStateChange".as_ptr().cast())?);
        let change: Change = std::mem::transmute(GetProcAddress(library, c"NtChangeProcessState".as_ptr().cast())?);
        let mut state = ptr::null_mut();
        if create(&mut state, 1, ptr::null(), process.0, 0) != 0 || state.is_null() {
            return None;
        }
        let lease = Handle(state);
        if change(lease.0, process.0, 0, ptr::null_mut(), 0, 0) != 0 {
            return None;
        }
        Some(lease)
    }
}

struct Lowered(Handle);
impl Lowered {
    fn begin(process: Handle) -> Option<Self> {
        unsafe {
            if GetPriorityClass(process.0) != NORMAL_PRIORITY_CLASS
                || SetPriorityClass(process.0, BELOW_NORMAL_PRIORITY_CLASS) == 0 {
                return None;
            }
        }
        Some(Self(process))
    }
}
impl Drop for Lowered {
    fn drop(&mut self) {
        unsafe {
            if GetPriorityClass(self.0.0) == BELOW_NORMAL_PRIORITY_CLASS {
                SetPriorityClass(self.0.0, NORMAL_PRIORITY_CLASS);
            }
        }
    }
}

fn foreground() -> Option<u32> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid); }
    (pid != 0).then_some(pid)
}

unsafe extern "system" fn collect(hwnd: HWND, context: LPARAM) -> i32 {
    unsafe {
        if IsWindowVisible(hwnd) != 0 {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let windows = &mut *(context as *mut HashMap<u32, bool>);
            *windows.entry(pid).or_insert(true) &= IsIconic(hwnd) != 0;
        }
    }
    1
}

fn windows() -> HashMap<u32, bool> {
    let mut result = HashMap::new();
    if unsafe { EnumWindows(Some(collect), (&raw mut result) as LPARAM) } == 0 {
        result.clear();
    }
    result
}

fn background(pid: u32, active: Option<u32>) -> bool {
    pid != 0 && pid != std::process::id() && active.is_some_and(|fg| fg != pid)
}

struct Idle { last: Usage, since: Instant, at: Instant }
impl Idle {
    fn update(&mut self, now: Instant, usage: Usage) -> bool {
        if !usage.quiet_since(self.last) || now.duration_since(self.at) > Duration::from_secs(6) {
            self.since = now;
        }
        self.last = usage;
        self.at = now;
        now.duration_since(self.since) >= IDLE
    }
}

#[derive(Default)]
struct Policy {
    idle: HashMap<u32, Idle>,
    lowered: HashMap<u32, Lowered>,
}

impl Policy {
    fn tick(&mut self, rules: &HashMap<PathBuf, Rule>, can_sleep: bool) -> HashMap<u32, Handle> {
        let mut sleeping = HashMap::new();
        let active = foreground();
        let visible = windows();
        let mut idle = HashMap::new();
        let mut lowered = HashMap::new();
        for (pid, minimized) in visible {
            if !background(pid, active) { continue; }
            let Some(query) = Handle::open(pid, 0) else { continue };
            let Some(path) = query.path() else { continue };
            let Some(rule) = rules.get(&path) else { continue };
            match rule {
                Rule::Focus => {
                    if let Some(h) = Handle::open(pid, PROCESS_SET_INFORMATION)
                        && h.path().as_ref() == Some(&path) && background(pid, foreground())
                        && let Some(guard) = Lowered::begin(h) {
                        lowered.insert(pid, guard);
                    }
                }
                Rule::Sleep if minimized => {
                    let Some(usage) = query.usage() else { continue };
                    let now = Instant::now();
                    let mut state = self.idle.remove(&pid).unwrap_or(Idle { last: usage, since: now, at: now });
                    if state.update(now, usage) && can_sleep && winrust_common::proc::children(&[pid]).is_empty()
                        && let Some(h) = Handle::open(pid, SLEEP_RIGHTS)
                        && h.path().as_ref() == Some(&path)
                        && h.usage().is_some_and(|current| current.quiet_since(usage))
                        && background(pid, foreground()) && windows().get(&pid) == Some(&true)
                        && let Some(lease) = suspend(&h) {
                        sleeping.insert(pid, lease);
                    }
                    idle.insert(pid, state);
                }
                _ => {}
            }
        }
        self.idle = idle;
        self.lowered = lowered;
        sleeping
    }
}

pub struct Worker(mpsc::Sender<()>, Option<thread::JoinHandle<()>>);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.send(());
        if let Some(worker) = self.1.take() { let _ = worker.join(); }
    }
}

pub fn start() -> Option<Worker> {
    let file = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("WinRust").join("app-policy.txt");
    if rules(&file).is_empty() || winrust_common::proc::elevated() { return None; }
    let (stop, rx) = mpsc::channel();
    let worker = thread::Builder::new().name("rs-app-policy".into()).spawn(move || {
        let mut policy = Policy::default();
        let mut asleep: HashMap<u32, Handle> = HashMap::new();
        let mut remaining = 0u32;
        loop {
            let allowed = rules(&file);
            if allowed.is_empty() { return; }
            asleep.retain(|pid, _| {
                Handle::open(*pid, 0).and_then(|h| h.path())
                    .is_some_and(|path| allowed.get(&path) == Some(&Rule::Sleep))
            });
            let leases = policy.tick(&allowed, remaining == 0);
            if !leases.is_empty() {
                asleep = leases;
                remaining = (REST.as_secs() + AWAKE.as_secs()) as u32;
            }
            let start = Instant::now();
            while start.elapsed() < AWAKE {
                let elapsed = start.elapsed();
                if elapsed >= FOCUS_SLICE {
                    policy.lowered.clear();
                }
                let next = if !policy.lowered.is_empty() { FOCUS_SLICE } else { AWAKE };
                let wait = next.saturating_sub(elapsed);
                let poll = !asleep.is_empty() || !policy.lowered.is_empty();
                if rx.recv_timeout(if poll { CHECK.min(wait) } else { wait }).is_ok() { return; }
                if poll {
                    let active = foreground();
                    if start.elapsed() >= FOCUS_SLICE {
                        policy.lowered.clear();
                    } else {
                        policy.lowered.retain(|&pid, _| background(pid, active));
                    }
                    if !asleep.is_empty() {
                        let visible = windows();
                        asleep.retain(|&pid, _| {
                            let keep = background(pid, active) && visible.get(&pid) == Some(&true);
                            if !keep { policy.idle.remove(&pid); }
                            keep
                        });
                    }
                }
            }
            policy.lowered.clear();
            remaining = remaining.saturating_sub(1);
            if remaining <= 1 { asleep.clear(); }
        }
    }).ok()?;
    Some(Worker(stop, Some(worker)))
}
