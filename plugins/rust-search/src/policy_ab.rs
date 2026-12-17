use super::*;
use std::{env, os::windows::process::CommandExt, process::{Child, Command, Stdio}};

#[test]
fn strict_rules_and_idle() {
    for bad in [r"sleep|chat.exe", r"focus|C:\Windows\app.exe", r"sleep|C:\bin\*.exe",
        r"sleep|C:\bin\Discord.exe", r"sleep|C:\bin\OpenVPN.exe", r"focus|C:\bin\cargo.exe",
        r"sleep|C:\tools\chrome.exe", r"sleep|C:\bin\download.exe", r"sleep|C:\tools\teams.exe"] {
        assert!(parse(bad).is_none());
    }
    assert_eq!(parse(r"sleep|C:\bin\demo.exe").unwrap().1, Rule::Sleep);
    assert_eq!(parse(r"focus|C:\bin\demo.exe").unwrap().1, Rule::Focus);
    assert!(!background(42, Some(42)));
    assert!(!background(42, None));
    assert!(!background(std::process::id(), Some(42)));
    let start = Instant::now();
    let u = Usage { birth: 10, cpu: 500, io: 1 };
    let mut idle = Idle { last: u, since: start, at: start };
    for i in 1..=600 {
        assert_eq!(idle.update(start + Duration::from_secs(i), u), i == 600);
    }
    for changed in [Usage { birth: 11, ..u }, Usage { io: 20_000, ..u }, Usage { cpu: 700_000, ..u }] {
        assert!(!changed.quiet_since(u));
    }
    assert!(!idle.update(start + Duration::from_secs(620), u));
}

fn pulse(id: &str) -> Handle {
    let name = format!("Local\\rs-test-{id}\0").encode_utf16().collect::<Vec<_>>();
    let h = unsafe { CreateEventW(ptr::null(), 0, 0, name.as_ptr()) };
    assert!(!h.is_null());
    Handle(h)
}

#[test]
#[ignore = "internal child with a hard timeout"]
fn worker() {
    let Ok(id) = env::var("AB_PULSE") else { return };
    let event = pulse(&id);
    let periodic = env::var_os("AB_PERIODIC").is_some();
    let start = Instant::now();
    let mut value = 7u64;
    while start.elapsed() < Duration::from_secs(75) {
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_micros(1600) {
            for _ in 0..1024 {
                value = std::hint::black_box(value.wrapping_mul(65537).wrapping_add(1));
            }
        }
        unsafe { SetEvent(event.0); }
        if periodic { thread::sleep(Duration::from_millis(48)); }
    }
}

struct Fixture {
    child: Child,
    process: Handle,
    event: Handle,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Fixture {
    fn run(id: &str, periodic: bool) -> Self {
        let key = format!("{}-{id}", std::process::id());
        let event = pulse(&key);
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args(["--exact", "app_policy::tests::worker", "--ignored", "--test-threads=1"])
            .creation_flags(CREATE_NO_WINDOW | NORMAL_PRIORITY_CLASS)
            .stdout(Stdio::null()).env("AB_PULSE", key).env_remove("AB_PERIODIC");
        if periodic { cmd.env("AB_PERIODIC", "1"); }
        let child = cmd.spawn().unwrap();
        let process = Handle::open(child.id(), PROCESS_SET_INFORMATION | PROCESS_SUSPEND_RESUME | PROCESS_QUERY_INFORMATION).unwrap();
        let this = Self { child, process, event };
        unsafe {
            assert_eq!(WaitForSingleObject(this.event.0, 5000), WAIT_OBJECT_0);
            assert_eq!(GetPriorityClass(this.process.0), NORMAL_PRIORITY_CLASS);
            if !periodic {
                let (mut mask, mut all) = (0, 0);
                assert_ne!(GetProcessAffinityMask(GetCurrentProcess(), &mut mask, &mut all), 0);
                assert_ne!(SetProcessAffinityMask(this.process.0, mask.isolate_lowest_one()), 0);
            }
        }
        this
    }

    fn cpu(&self) -> u64 { self.process.usage().unwrap().cpu }
}

#[test]
#[ignore = "isolated synthetic process, no live policy or user applications"]
fn sleep_ab() {
    let fixture = Fixture::run("sleep", true);
    for pair in 0..6 {
        for after in [pair % 2 != 0, pair % 2 == 0] {
            let cpu = fixture.cpu();
            let begin = Instant::now();
            let mut wake = 0;
            if after {
                let h = Handle::open(fixture.child.id(), SLEEP_RIGHTS).unwrap();
                let guard = suspend(&h).expect("State object support required");
                unsafe { ResetEvent(fixture.event.0); }
                while begin.elapsed() < REST {
                    thread::sleep(CHECK.min(REST.saturating_sub(begin.elapsed())));
                    std::hint::black_box(foreground());
                    std::hint::black_box(windows());
                }
                unsafe { assert_eq!(WaitForSingleObject(fixture.event.0, 0), WAIT_TIMEOUT); }
                let t = Instant::now();
                drop(guard);
                unsafe { assert_eq!(WaitForSingleObject(fixture.event.0, 1500), WAIT_OBJECT_0); }
                wake = t.elapsed().as_micros();
            }
            thread::sleep((REST + AWAKE).saturating_sub(begin.elapsed()));
            println!("AB_SLEEP {pair} {after} {} {} {wake}", fixture.cpu() - cpu, begin.elapsed().as_micros());
        }
    }
}

#[test]
#[ignore = "two synthetic workers sharing one logical processor"]
fn focus_ab() {
    let fg = Fixture::run("fg", false);
    let bg = Fixture::run("bg", false);
    for pair in 0..6 {
        for after in [pair % 2 != 0, pair % 2 == 0] {
            thread::sleep(Duration::from_millis(100));
            let (a, b) = (fg.cpu(), bg.cpu());
            let start = Instant::now();
            let guard = after.then(|| Lowered::begin(Handle::open(bg.child.id(), PROCESS_SET_INFORMATION).unwrap()).unwrap());
            thread::sleep(FOCUS_SLICE);
            drop(guard);
            let bg_slice = bg.cpu();
            thread::sleep(AWAKE.saturating_sub(start.elapsed()));
            println!("AB_FOCUS {pair} {after} {} {} {} {}", fg.cpu() - a, bg.cpu() - b, start.elapsed().as_micros(), bg.cpu() - bg_slice);
            unsafe { assert_eq!(GetPriorityClass(bg.process.0), NORMAL_PRIORITY_CLASS); }
        }
    }
}
