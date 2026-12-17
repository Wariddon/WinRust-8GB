//! Isolated release harness. No access to the live service or user files.
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};
use windows_sys::Win32::System::{ProcessStatus::*, Threading::GetCurrentProcess};

fn memory() -> [usize; 3] {
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    unsafe {
        assert_ne!(K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut m).cast(), size_of_val(&m) as u32), 0);
    }
    [m.PrivateUsage, m.WorkingSetSize, m.PeakWorkingSetSize]
}

#[test]
#[ignore = "run with bench-8gb/policy.py"]
fn compare() {
    let path = PathBuf::from(env::var_os("AB_INDEX").unwrap());
    let count: usize = env::var("AB_COUNT").unwrap().parse().unwrap();
    let mode = env::var("AB_MODE").unwrap();
    if mode == "prepare" {
        let mut idx = Index::new();
        idx.ents.reserve_exact(count + 7);
        idx.bigrams.reserve_exact(count + 7);
        idx.arena.reserve_exact(24 * count);
        for i in 0..count {
            let prefix = match i % 10007 {
                0 => "WinRust",
                1 => "\u{e44}\u{e17}\u{e22}",
                _ => "package",
            };
            idx.insert(i as u64 + 7, 5, &format!("{prefix}-{:08x}.json", (i as u32).wrapping_mul(2654435761)));
        }
        let mut out = BufWriter::new(File::create_new(path).unwrap());
        idx.write_to(&mut out, 777, 29).unwrap();
        out.flush().unwrap();
        return;
    }
    let initial = memory();
    let start = Instant::now();
    let (idx, jid, usn) = if mode == "before" {
        Index::read_from(&fs::read(&path).unwrap()).unwrap()
    } else {
        mapped::load(&path).unwrap()
    };
    let elapsed = start.elapsed().as_micros();
    assert_eq!((idx.len(), jid, usn), (count, 777, 29));
    if mode == "after" { assert!(idx.prefix.is_some()); }
    let loaded = memory();
    let mut hash = DefaultHasher::new();
    let mut times = Vec::new();
    let mut hits = Vec::new();
    for round in 0..4 {
        for q in ["winrust", "\u{e44}\u{e17}\u{e22}", "ff15b", "nonexistent"] {
            let terms = [q.to_owned()];
            let begin = Instant::now();
            let result = query_with_limit(&idx, 'C', &terms, 2, &[]);
            if round > 0 {
                times.push(begin.elapsed().as_micros());
            } else {
                hits.push(result.1);
            }
            result.hash(&mut hash);
        }
    }
    println!("AB_INDEX {elapsed} {} {} {} {} {} {hits:?} {times:?}",
        loaded[0].saturating_sub(initial[0]), loaded[1], loaded[2], memory()[1], hash.finish());
    std::hint::black_box(idx);
}
