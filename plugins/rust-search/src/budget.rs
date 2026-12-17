use crate::load::Sampler;
use winrust_common::resources;
use std::{
    sync::atomic::{AtomicU8, Ordering::Relaxed},
    thread,
    time::Duration,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};

static LEVEL: AtomicU8 = AtomicU8::new(0);

fn pressure(cpu: u32, ram: u32) -> u8 {
    if cpu >= 90 || ram >= 93 {
        2
    } else if cpu >= 75 || ram >= 85 {
        1
    } else {
        0
    }
}

pub fn start() {
    let mut s = Sampler::default();
    let mut policy = resources::Policy::default();
    let initial = s.sample().1;
    policy.update(0, initial);
    LEVEL.store(pressure(0, initial), Relaxed);
    let _ = thread::Builder::new()
        .name("rs-load".into())
        .spawn(move || {
            loop {
                thread::sleep(Duration::from_secs(1));
                let (cpu, ram) = s.sample();
                policy.update(cpu, ram);
                let floor = match resources::level() {
                    resources::CRITICAL => 2, resources::ECO => 1, _ => 0,
                };
                LEVEL.store(pressure(cpu, ram).max(floor), Relaxed);
            }
        });
}

pub fn capacity() -> usize {
    thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2).min(4))
}

pub fn workers(slots: usize) -> usize {
    limit(capacity(), slots, LEVEL.load(Relaxed))
}

fn limit(cap: usize, slots: usize, level: u8) -> usize {
    let allowed = match level {
        0 => cap,
        1 => cap.min(2),
        _ => 1,
    };
    allowed.min(slots.div_ceil(32768).max(1))
}

/// Only for background work. The guard cannot move to another OS thread.
pub struct Priority(Option<i32>, std::marker::PhantomData<*mut ()>);

pub fn background() -> Priority {
    lower(resources::level() >= resources::BALANCED || LEVEL.load(Relaxed) > 0)
}

fn lower(active: bool) -> Priority {
    let mut restore = None;
    if active {
        unsafe {
            let h = GetCurrentThread();
            let old = GetThreadPriority(h);
            if old != i32::MAX
                && old > THREAD_PRIORITY_BELOW_NORMAL
                && SetThreadPriority(h, THREAD_PRIORITY_BELOW_NORMAL) != 0
            {
                restore = Some(old);
            }
        }
    }
    Priority(restore, std::marker::PhantomData)
}

impl Drop for Priority {
    fn drop(&mut self) {
        if let Some(old) = self.0 {
            unsafe {
                SetThreadPriority(GetCurrentThread(), old);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caps_follow_load_and_index_size() {
        for (cpu, ram, want) in [(0, 80, 4), (75, 0, 2), (0, 85, 2), (90, 0, 1), (0, 93, 1)] {
            assert_eq!(limit(4, 500_000, pressure(cpu, ram)), want);
        }
        assert_eq!(limit(4, 500, 0), 1);
        assert_eq!(limit(1, 500_000, 1), 1);
    }
    #[test]
    fn priority_restores_on_scope_exit() {
        let current = || unsafe { GetThreadPriority(GetCurrentThread()) };
        let before = current();
        {
            let _guard = lower(false);
            assert_eq!(current(), before);
        }
        let during;
        {
            let _guard = lower(true);
            during = current();
        }
        println!("thread priority: {before} -> {during} -> {}", current());
        assert_eq!(during, before.min(THREAD_PRIORITY_BELOW_NORMAL));
        assert_eq!(current(), before);
    }
}
