//! topbar: widgets: the built-in processor and memory ones (#205) and the mods'. The `widget` blocks of the mods run in rs-launcher (with the user's normal rights, never in this
//! elevated bar); their texts arrive in %LOCALAPPDATA%\WinRust\widgets.txt, one per line, rewritten only when one
//! changes. They sit as small pills between the tray icons and the system group. Not on a side bar: text does not fit.
//!
//! A pill keeps the room it was given. `Layout` takes the widgets' width off the row (`sys.0 - widgets::width()`), and the
//! tray, the button width and the start of the row are laid out from that number. Measuring the text as it is at the
//! moment made "CPU 9%" and "CPU 100%" two different widths, so the whole bar (icons included) jumped sideways every time
//! the value was repainted (#466).
use super::*;
use std::sync::Mutex;
use winrust_common::resources;
thread_local! {
    static POLICY: RefCell<resources::Policy> = RefCell::new(resources::Policy::default());
}


static TEXTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static STAMP: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);

fn file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|a| PathBuf::from(a).join(r"WinRust\widgets.txt"))
}

static OWN: Mutex<Vec<String>> = Mutex::new(Vec::new()); // the built-in ones, left of the mods'
static TIMES: Mutex<(u64, u64)> = Mutex::new((0, 0)); // (idle, total) processor time at the last look

/// Percent busy between two (idle, total) readings.
fn busy(was: (u64, u64), now: (u64, u64)) -> u64 {
    let (idle, total) = (now.0.saturating_sub(was.0), now.1.saturating_sub(was.1));
    if total == 0 { 0 } else { (total.saturating_sub(idle) * 100 + total / 2) / total }
}

static NET: Mutex<Option<(std::time::Instant, u64, u64)>> = Mutex::new(None); // (when, bytes in, bytes out) at the last look

/// Bytes received and sent by the physical adapters that are up (virtual ones would count the same traffic twice).
fn net_octets() -> (u64, u64) {
    use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    let mut t: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    let (mut rx, mut tx) = (0u64, 0u64);
    unsafe {
        if GetIfTable2(&mut t) != 0 || t.is_null() {
            return (0, 0);
        }
        let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
        for r in rows.iter().filter(|r| r.OperStatus == 1 && r.InterfaceAndOperStatusFlags._bitfield & 1 != 0) {
            rx += r.InOctets;
            tx += r.OutOctets;
        }
        FreeMibTable(t as _);
    }
    (rx, tx)
}

/// A rate in at most 4 characters ("512B", "34K", "1.2M", "120M"), so the pill never needs more than `sample` gives it.
fn rate(bytes: u64) -> String {
    let b = bytes as f64;
    if bytes < 1000 { format!("{bytes}B") }
    else if b < 1000.0 * 1024.0 { format!("{:.0}K", b / 1024.0) }
    else if b < 10.0 * 1048576.0 { format!("{:.1}M", b / 1048576.0) }
    else { format!("{:.0}M", (b / 1048576.0).min(999.0)) }
}

fn net_text() -> String {
    let (rx, tx) = net_octets();
    let now = std::time::Instant::now();
    let was = NET.lock().unwrap().replace((now, rx, tx));
    let (down, up) = match was {
        Some((t, r0, t0)) if now > t => {
            let secs = (now - t).as_secs_f64();
            ((rx.saturating_sub(r0) as f64 / secs) as u64, (tx.saturating_sub(t0) as f64 / secs) as u64)
        }
        _ => (0, 0),
    };
    format!("↓{} ↑{}", rate(down), rate(up))
}

const HISTORY: usize = 6;
static LOAD: Mutex<[u8; HISTORY]> = Mutex::new([0; HISTORY]);

fn record(samples: &mut [u8; HISTORY], percent: u8) -> bool {
    let before = *samples;
    samples.rotate_left(1);
    samples[HISTORY - 1] = percent;
    *samples != before
}

pub(crate) fn meter_width() -> i32 {
    if crate::opt(Opt::CpuWidget) == 2 && !vert() { sc(30) } else { 0 }
}

pub(crate) fn cpu_tip() -> String {
    format!("CPU {}%", LOAD.lock().unwrap()[HISTORY - 1])
}

// Six one-second samples, newest at the right. A faint full-height track shows the scale.
unsafe fn paint_meter(dc: HDC, left: i32, mid: i32, w: i32) {
    let p = pal();
    let samples = *LOAD.lock().unwrap();
    let h = sc(18);
    let start = left + (w - sc(23)) / 2;
    for (i, &pct) in samples.iter().enumerate() {
        let x = i as i32 * 4;
        let r = RECT { left: start + sc(x), right: start + sc(x + 3), top: mid - h / 2, bottom: mid - h / 2 + h };
        fill(dc, r, mix(p.bg, p.text, 0.14), sc(2));
        let height = ((h * pct as i32 + 50) / 100).max(sc(2));
        let color = if i == HISTORY - 1 { p.text } else { p.accent };
        fill(dc, RECT { top: r.bottom - height, ..r }, color, sc(2));
    }
}

fn own() -> (Vec<String>, bool) {
    let mut changed = false;
    use windows_sys::Win32::System::Threading::GetSystemTimes;
    let mut v = Vec::new();
    let cpu;
    {
        let mut t: [FILETIME; 3] = unsafe { zeroed() };
        let [idle, kernel, user] = &mut t;
        unsafe { GetSystemTimes(idle, kernel, user) };
        let n = |f: &FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
        let now = (n(&t[0]), n(&t[1]) + n(&t[2])); // kernel time includes the idle time
        let was = std::mem::replace(&mut *TIMES.lock().unwrap(), now);
        let pct = if was.1 == 0 { 0 } else { busy(was, now) as u8 };
        cpu = pct;
        if crate::opt(Opt::CpuWidget) == 2 {
            changed = record(&mut LOAD.lock().unwrap(), pct);
        } else if crate::opt(Opt::CpuWidget) != 0 {
            v.push(format!("CPU {pct}%"));
        }
    }
    let (ram, _) = resources::memory();
    POLICY.with_borrow_mut(|p| p.update(cpu as u32, ram));
    if crate::opt(Opt::MemWidget) != 0 {
        v.push(format!("RAM {ram}%"));
    }
    if crate::opt(Opt::NetWidget) != 0 {
        v.push(net_text());
    }
    (v, changed)
}

fn texts() -> Vec<String> {
    let mut v = OWN.lock().unwrap().clone();
    v.extend(TEXTS.lock().unwrap().iter().cloned());
    v
}

/// Once a second: true when a widget's text changed.
pub(crate) fn poll() -> bool {
    let previous = resources::level();
    let (new, meter_changed) = own();
    let changed = std::mem::replace(&mut *OWN.lock().unwrap(), new.clone()) != new;
    poll_mods() | changed | meter_changed | (previous != resources::level())
}

/// Reads the file again when it changed; true when the texts did.
fn poll_mods() -> bool {
    let Some(f) = file() else { return false };
    let stamp = std::fs::metadata(&f).and_then(|m| m.modified()).ok();
    if *STAMP.lock().unwrap() == stamp {
        return false;
    }
    *STAMP.lock().unwrap() = stamp;
    let new = parse(&std::fs::read_to_string(&f).unwrap_or_default());
    let mut t = TEXTS.lock().unwrap();
    let changed = *t != new;
    *t = new;
    changed
}

/// At most 6 widgets of at most 40 characters: a mod must not push the tray off the bar.
fn parse(s: &str) -> Vec<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| l.chars().take(40).collect()).take(6).collect()
}

const PAD: i32 = 10; // inside a pill, each side
const GAP: i32 = 4;

/// The widest a built-in pill can get: a percentage is 0..100, so "CPU 100%" needs the room "CPU 9%" gets as well.
fn sample(s: &str) -> &str {
    if s.starts_with("CPU ") {
        "CPU 100%"
    } else if s.starts_with("RAM ") {
        "RAM 100%"
    } else if s.starts_with('↓') {
        "↓999M ↑999M"
    } else {
        s // a mod's own text: no pattern to widen it to, the latch below keeps it from wobbling
    }
}

/// (the digit cell the widths were latched at, the pill widths)
static SLOTS: Mutex<(i32, Vec<i32>)> = Mutex::new((0, Vec::new()));

/// Pill widths for these texts: whole digit cells, and never smaller than a pill has already been in this run, so a value
/// that gains or loses a digit (or a mod that rewrites its text) cannot resize anything on the bar.
fn slots(dc: HDC, f: HFONT, t: &[String]) -> Vec<i32> {
    let cell = unsafe { text_size(dc, f, "0").0.max(1) };
    let mut g = SLOTS.lock().unwrap();
    if g.0 != cell || g.1.len() != t.len() {
        *g = (cell, vec![0; t.len()]); // another scale or face, or another set of widgets: measure afresh
    }
    for (i, s) in t.iter().enumerate() {
        let want = unsafe { text_size(dc, f, sample(s)).0 } + 2 * sc(PAD);
        let want = (want + cell - 1) / cell * cell; // a digit more is a whole cell, never half of one
        if want > g.1[i] {
            g.1[i] = want;
        }
    }
    g.1.clone()
}

/// The width the widgets take on the bar (0 without any, or on a side bar).
pub(crate) fn width() -> i32 {
    let t = texts();
    if t.is_empty() || vert() {
        return meter_width();
    }
    unsafe {
        let [_, f_small, _, _] = bar_fonts();
        let dc = CreateCompatibleDC(null_mut());
        let w: i32 = slots(dc, f_small, &t).iter().map(|w| w + sc(GAP)).sum::<i32>() + sc(GAP);
        DeleteDC(dc);
        w + meter_width()
    }
}

pub(crate) unsafe fn paint(dc: HDC, x0: i32, top: i32, bot: i32) {
    let meter = meter_width();
    if meter > 0 {
        paint_meter(dc, x0, (top + bot) / 2, meter);
    }
    let t = texts();
    if t.is_empty() || vert() {
        return;
    }
    let [_, f_small, _, _] = bar_fonts();
    let ws = slots(dc, f_small, &t); // the widths `width()` gave the layout: a pill keeps its size when it is repainted
    let mut x = x0 + meter + sc(GAP);
    let (pt, pb) = (top + sc(4), bot - sc(4));
    for (i, s) in t.iter().enumerate() {
        let w = ws.get(i).copied().unwrap_or(0);
        let warn = s.starts_with("RAM ") && resources::level() == resources::CRITICAL;
        let bg = if warn { mix(pal().bg, 0x003c45ff, 0.55) } else { mix(pal().bg, pal().hover, 0.8) };
        fill(dc, RECT { left: x, top: pt, right: x + w, bottom: pb }, bg, sc(8));
        SelectObject(dc, f_small);
        text(dc, s, RECT { left: x, top: pt, right: x + w, bottom: pb }, pal().text, DT_CENTER);
        x += w + sc(GAP);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rates_are_short() {
        assert_eq!(super::rate(0), "0B");
        assert_eq!(super::rate(999), "999B");
        assert_eq!(super::rate(1000), "1K");
        assert_eq!(super::rate(34 * 1024), "34K");
        assert_eq!(super::rate(1_500_000), "1.4M");
        assert_eq!(super::rate(120 * 1048576), "120M");
        assert_eq!(super::rate(u64::MAX), "999M");
    }

    #[test]
    fn processor_load_is_the_share_not_idle() {
        assert_eq!(super::busy((100, 200), (150, 400)), 75);
        assert_eq!(super::busy((0, 0), (0, 0)), 0);
    }

    #[test]
    fn meter_keeps_six_samples_and_stops_repainting_at_rest() {
        let mut samples = [0; super::HISTORY];
        for v in [100, 0, 25, 50, 75, 99, 30] {
            assert!(super::record(&mut samples, v));
        }
        assert_eq!(samples, [0, 25, 50, 75, 99, 30]);
        for _ in 0..5 { assert!(super::record(&mut samples, 30)); }
        assert!(!super::record(&mut samples, 30));
    }

    #[test]
    fn caps() {
        let many = (0..9).map(|i| format!("w{i}")).collect::<Vec<_>>().join("\n");
        assert_eq!(super::parse(&many).len(), 6);
        assert_eq!(super::parse(&"x".repeat(80))[0].chars().count(), 40);
        assert_eq!(super::parse("\n  \nCPU 5%\n"), vec!["CPU 5%"]);
    }

    #[test]
    fn a_built_in_pill_is_measured_at_its_widest() {
        // 9% and 100% must be the same pill: the layout takes its width, so the value must not move the tray
        assert_eq!(super::sample("CPU 9%"), "CPU 100%");
        assert_eq!(super::sample("RAM 7%"), "RAM 100%");
        assert_eq!(super::sample("CPU 100%"), "CPU 100%");
        assert_eq!(super::sample("12:30"), "12:30"); // a mod's own text is taken as it is
    }
}

// Respect the exact latched text slots. A mod or network widget is not a RAM button.
pub(super) fn hit(offset: i32) -> i32 {
    let meter = meter_width();
    if offset < meter { return CPU_METER; }
    let x = meter + sc(GAP);
    let own = OWN.lock().unwrap();
    let widths = SLOTS.lock().unwrap();
    hit_slot(offset, x, sc(GAP), &own, &widths.1)
}

fn hit_slot(offset: i32, mut x: i32, gap: i32, own: &[String], widths: &[i32]) -> i32 {
    for (text, width) in own.iter().zip(widths) {
        if (x..x+width).contains(&offset) && (text.starts_with("CPU ") || text.starts_with("RAM ")) {
            return RESOURCES;
        }
        x += width + gap;
    }
    NONE
}

pub(super) fn summary() -> String {
    let (_, available) = resources::memory();
    format!("{} · {} MiB free{}", resources::name(), available, if resources::hot() { " · Cooling" } else { "" })
}

// Sample on demand, not during the one-second status poll. Never read titles or command lines.
fn largest_apps() -> Vec<(String, usize)> {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2},
        Threading::PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let mut groups = std::collections::HashMap::<String,usize>::new();
    for (pid, name) in winrust_common::proc::list() {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() { continue; }
            let mut mem = PROCESS_MEMORY_COUNTERS_EX2::default();
            let size = size_of_val(&mem) as u32;
            let ok = K32GetProcessMemoryInfo(h, (&raw mut mem).cast(), size);
            CloseHandle(h);
            if ok != 0 && mem.PrivateWorkingSetSize > 0 {
                *groups.entry(name.to_lowercase()).or_default() += mem.PrivateWorkingSetSize;
            }
        }
    }
    let mut rows: Vec<_> = groups.into_iter().collect();
    rows.sort_unstable_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
    rows.truncate(6);
    rows
}

pub(super) unsafe fn resource_menu(cx: i32) {
    let mut rows: Vec<_> = largest_apps().into_iter().map(|(name, bytes)| {
        fly::MItem::new(name.trim_end_matches(".exe")).hint(format!("{} MiB", bytes >> 20))
    }).collect();
    if rows.is_empty() { rows.push(fly::MItem::new("No memory data")); }
    let more = rows.len();
    rows.push(fly::MItem::new("Task Manager").sep());
    let head = (null_mut(), "\u{E950}", "Private RAM".into(), summary());
    fly::menu(cx, Some(head), rows, move |i| {
        if i == more {
            open(&wide(&format!(r"{}\System32\taskmgr.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))));
        }
    });
}

#[cfg(test)]
#[test]
fn live_private_ram_rows_are_sorted() {
    let rows = largest_apps();
    assert!(!rows.is_empty() && rows.len() <= 6);
    assert!(rows.windows(2).all(|p| p[0].1 >= p[1].1));
}

#[cfg(test)]
#[test]
fn only_resource_slots_open_the_monitor() {
    let texts = ["CPU 15%", "RAM 92%", "↓10K ↑1K"].map(String::from);
    let at = |x| hit_slot(x, 4, 4, &texts, &[80, 82, 90]);
    for x in [4, 83, 88, 169] { assert_eq!(at(x), RESOURCES); }
    for x in [0, 84, 87, 170, 180, 270] { assert_eq!(at(x), NONE); }
}
