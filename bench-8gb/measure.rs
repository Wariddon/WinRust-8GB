use std::hint::black_box;
#[cfg(not(feature = "heap"))]
use std::time::Instant;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetProcessTimes(
        h: isize,
        created: *mut u64,
        ended: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
}

fn cpu_ms() -> f64 {
    let (mut a, mut b, mut k, mut u) = (0, 0, 0, 0);
    assert_ne!(
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u) },
        0
    );
    (k + u) as f64 / 10_000.0
}

// Instrumented build only. Wall/CPU measurements use the standard allocator without atomics.
#[cfg(feature = "heap")]
mod heap {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    #[global_allocator]
    static ALLOC: Count = Count;
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);
    struct Count;
    unsafe impl GlobalAlloc for Count {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(l) };
            if !p.is_null() {
                PEAK.fetch_max(LIVE.fetch_add(l.size(), SeqCst) + l.size(), SeqCst);
            }
            p
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            LIVE.fetch_sub(l.size(), SeqCst);
            unsafe { System.dealloc(p, l) };
        }
    }
    pub fn start() -> usize {
        let live = LIVE.load(SeqCst);
        PEAK.store(live, SeqCst);
        live
    }
    pub fn peak(base: usize) -> usize {
        PEAK.load(SeqCst).saturating_sub(base)
    }
}

const N: u64 = 300_000;
fn main() {
    let mut a = old::Index::new();
    let mut b = new::Index::new();
    for i in 1..=N {
        let name = match i % 1000 {
            0 => format!("Report-ไทย-{i:06}.txt"),
            1 => format!("Report-{i:06}.EXE"),
            2 => format!("Report-{i:06}.lnk"),
            _ => format!("Report-{i:06}.txt"),
        };
        a.insert(i, 0, &name);
        b.insert(i, 0, &name);
    }
    let max = std::thread::available_parallelism().unwrap().get().min(8);
    let policies = [
        ("original", max),
        ("normal", new::policy(20, 75)),
        ("busy", new::policy(78, 87)),
        ("critical", new::policy(95, 94)),
    ];
    println!("case,policy,workers,hits,round,iterations,wall_ms_total,cpu_ms_total,peak_bytes");
    for (label, term) in [
        ("broad", "report"),
        ("rare", "299999"),
        ("unicode", "ไทย"),
        ("none", "missing"),
    ] {
        let terms = [String::from(term)];
        let run = |k: usize| {
            if k == 0 {
                old::query(&a, 'C', &terms)
            } else {
                new::query_with_limit(&b, 'C', &terms, policies[k].1, &[])
            }
        };
        let reference = run(0);
        for k in 1..4 {
            assert_eq!(reference, run(k));
        }
        for round in 0..if cfg!(feature = "heap") { 3 } else { 12 } {
            for j in 0..4 {
                let k = (round + j) % 4;
                let (policy, workers) = policies[k];
                #[cfg(feature = "heap")]
                {
                    let base = heap::start();
                    black_box(run(k));
                    let peak = heap::peak(base);
                    println!(
                        "{label},{policy},{workers},{},{round},1,,,{peak}",
                        reference.1
                    );
                }
                #[cfg(not(feature = "heap"))]
                {
                    let it = if label == "unicode" { 32 } else { 12 };
                    let cpu = cpu_ms();
                    let start = Instant::now();
                    for _ in 0..it {
                        black_box(run(k));
                    }
                    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                    let cpu = cpu_ms() - cpu;
                    println!(
                        "{label},{policy},{workers},{},{round},{it},{elapsed:.5},{cpu:.5},",
                        reference.1
                    );
                }
            }
        }
    }
}
