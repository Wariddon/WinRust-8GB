//! Local diagnostics in the interactive launcher only. No file names, arguments or windows.
use super::load::{Sampler, ticks};
use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME},
    System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

#[path = "growth.rs"]
mod growth;

const MAX_LOG: u64 = 256 * 1024;
const COOLDOWN: Duration = Duration::from_secs(60);
const INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Gate(Option<Instant>);
impl Gate {
    fn trigger(&mut self, now: Instant, cpu: u32, ram: u32) -> bool {
        if cpu.max(ram) < 90
            || self
                .0
                .is_some_and(|last| now.duration_since(last) < COOLDOWN)
        {
            return false;
        }
        self.0 = Some(now);
        true
    }
}

type Snapshot = HashMap<(u32, u64), (String, u64, usize)>; // pid + creation time handles PID reuse

fn snapshot() -> Snapshot {
    let mut out = Snapshot::new();
    for (pid, name) in winrust_common::proc::list() {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                continue;
            }
            let [mut created, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
            let ok = GetProcessTimes(h, &mut created, &mut exit, &mut kernel, &mut user);
            let mut mem = PROCESS_MEMORY_COUNTERS_EX::default();
            let has_mem = K32GetProcessMemoryInfo(
                h,
                (&raw mut mem).cast(),
                size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            );
            CloseHandle(h);
            if ok != 0 {
                let private = if has_mem != 0 { mem.PrivateUsage } else { 0 };
                out.insert(
                    (pid, ticks(created)),
                    (name, ticks(kernel) + ticks(user), private),
                );
            }
        }
    }
    out
}

fn leaders(before: &Snapshot, after: Snapshot, dt: Duration, cores: usize) -> String {
    // Sum the browser's renderer processes under one executable name.
    let mut grouped = HashMap::<String, (u64, usize)>::new();
    for (key, (name, time, private)) in after {
        let e = grouped.entry(name.to_ascii_lowercase()).or_default();
        if let Some((_, prev, _)) = before.get(&key) {
            e.0 += time.saturating_sub(*prev);
        }
        e.1 += private;
    }
    let mut rows: Vec<_> = grouped.into_iter().collect();
    rows.sort_unstable_by_key(|(_, (cpu, _))| std::cmp::Reverse(*cpu));
    let scale = dt.as_secs_f64().max(0.001) * 100_000.0 * cores.max(1) as f64;
    let cpu = rows
        .iter()
        .filter(|(_, (cpu, _))| *cpu > 0)
        .take(3)
        .map(|(name, (cpu, _))| format!("{name:?} {:.1}%", *cpu as f64 / scale))
        .collect::<Vec<_>>();
    rows.sort_unstable_by_key(|(_, (_, bytes))| std::cmp::Reverse(*bytes));
    let mem = rows
        .iter()
        .filter(|(_, (_, bytes))| *bytes > 0)
        .take(3)
        .map(|(name, (_, bytes))| format!("{name:?} {}MiB", bytes >> 20))
        .collect::<Vec<_>>();
    format!(
        "cpu_next_1s=[{}] private_commit=[{}]",
        cpu.join(", "),
        mem.join(", ")
    )
}

fn append(path: &Path, line: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::metadata(path).is_ok_and(|m| m.len() + line.len() as u64 + 1 > MAX_LOG) {
        fs::rename(path, path.with_extension("old"))?;
    }
    writeln!(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?,
        "{line}"
    )
}

fn record(path: &Path, cpu: u32, ram: u32, first: Snapshot) -> io::Result<()> {
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let t = Instant::now();
    thread::sleep(INTERVAL);
    let second = snapshot();
    let top = leaders(
        &first,
        second,
        t.elapsed(),
        thread::available_parallelism().map_or(1, |n| n.get()),
    );
    append(path, &format!("unix={unix} cpu={cpu}% ram={ram}% {top}"))
}

pub const TRIM: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 61;
pub fn start(main: isize) {
    if std::env::var_os("WINRUST_NO_MONITOR").is_some() {
        return;
    }
    let Some(dir) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let path = PathBuf::from(dir)
        .join("WinRust")
        .join("resource-spikes.log");
    let _ = thread::Builder::new()
        .name("rs-monitor".into())
        .spawn(move || {
            winrust_common::resources::worker(true);
            let mut trends = growth::Trends::default();
            let mut gate = Gate::default();
            let mut sampler = Sampler::default();
            let mut policy = winrust_common::resources::Policy::default();
            policy.update(0, sampler.sample().1);
            loop {
                thread::sleep(INTERVAL);
                let (cpu, ram) = sampler.sample();
                let before = winrust_common::resources::level();
                policy.update(cpu, ram);
                if winrust_common::resources::level() > before {
                    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(main as _, TRIM, 0, 0); }
                }
                let now = Instant::now();
                let spike = gate.trigger(now, cpu, ram);
                if spike || trends.due(now) {
                    let first = snapshot();
                    trends.observe(now, &first, |pid, name, from, to| {
                        let unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                        let line = format!("unix={unix} sustained_growth pid={pid} exe={name:?} private_mib={}..{}", from >> 20, to >> 20);
                        let _ = append(&path, &line);
                    });
                    if spike {
                        let _ = record(&path, cpu, ram, first);
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn throttle_and_rearm() {
        let mut g = Gate::default();
        let t = Instant::now();
        assert!(!g.trigger(t, 89, 89));
        assert!(g.trigger(t, 90, 20));
        assert!(!g.trigger(t + Duration::from_secs(59), 99, 99));
        assert!(g.trigger(t + COOLDOWN, 20, 90));
    }

    #[test]
    fn group_by_name_and_ignore_recycled_pid_cpu() {
        let first = Snapshot::from([
            ((1, 1), ("app".into(), 5, 0)),
            ((2, 2), ("app".into(), 5, 0)),
        ]);
        let second = Snapshot::from([
            ((1, 1), ("App".into(), 5_000_005, 1 << 20)),
            ((2, 3), ("app".into(), 20_000_000, 2 << 20)),
        ]);
        let s = leaders(&first, second, INTERVAL, 2);
        assert_eq!(
            s,
            r#"cpu_next_1s=["app" 25.0%] private_commit=["app" 3MiB]"#
        );
    }

    #[test]
    fn sampling_cost() {
        let mut sampler = Sampler::default();
        let t = Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(sampler.sample());
        }
        println!("1000 system samples: {:?}", t.elapsed());
        let t = Instant::now();
        let snap = snapshot();
        let elapsed = t.elapsed();
        assert!(snap.keys().any(|(pid, _)| *pid == std::process::id()));
        println!("one process snapshot: {elapsed:?}");
    }

    #[test]
    fn record_and_rotate_in_temp_directory() {
        let p = std::env::temp_dir().join(format!(
            "rs-smoke-{}-{:?}.log",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::File::create_new(&p).unwrap().set_len(MAX_LOG).unwrap();
        record(&p, 95, 60, snapshot()).unwrap(); // synthetic trigger, real local process samples
        let line = fs::read_to_string(&p).unwrap();
        assert!(line.contains("cpu=95% ram=60%") && line.contains("MiB"));
        assert_eq!(
            fs::metadata(p.with_extension("old")).unwrap().len(),
            MAX_LOG
        );
        fs::remove_file(p.with_extension("old")).unwrap();
        fs::remove_file(p).unwrap();
    }
}
