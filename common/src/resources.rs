//! Local resource policy. Each resident component reuses its own one-second samples.
//! No process-wide priority changes, cross-process suspension or working-set trims.
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use windows_sys::Win32::System::{SystemInformation::*, Threading::*};

pub const BALANCED: u8 = 1;
pub const ECO: u8 = 2;
pub const CRITICAL: u8 = 3;
static LEVEL: AtomicU8 = AtomicU8::new(0);
static HOT: AtomicU8 = AtomicU8::new(0);

pub fn memory() -> (u32, u64) {
    let mut info = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut info) };
    (info.dwMemoryLoad, info.ullAvailPhys >> 20)
}

pub fn band(ram: u32) -> u8 {
    match ram { 0..=74 => 0, 75..=84 => BALANCED, 85..=92 => ECO, _ => CRITICAL }
}

pub fn level() -> u8 { LEVEL.load(Relaxed) }
pub fn hot() -> bool { HOT.load(Relaxed) != 0 }
pub fn name() -> &'static str {
    ["Normal", "Balanced", "Eco", "Critical"][level() as usize]
}

#[derive(Default)]
pub struct Policy {
    high: u8,
    low: u8,
    cooling: bool,
    relief: u8,
    current: u8,
}

impl Policy {
    fn step(&mut self, cpu: u32, ram: u32) {
        self.high = if cpu >= 75 { self.high.saturating_add(1) } else { 0 };
        self.low = if cpu <= 55 { self.low.saturating_add(1) } else { 0 };
        if self.high >= 10 { self.cooling = true; }
        if self.low >= 20 { self.cooling = false; }
        let want = band(ram).max(if self.cooling { ECO } else { 0 });
        self.relief = if want < self.current { self.relief + 1 } else { 0 };
        if want >= self.current || self.relief >= 5 {
            self.current = want;
            self.relief = 0;
        }
    }

    pub fn update(&mut self, cpu: u32, ram: u32) {
        self.step(cpu, ram);
        LEVEL.store(self.current, Relaxed);
        HOT.store(self.cooling as u8, Relaxed);
    }
}

pub fn start_icons(level: u8) -> usize { [512, 256, 128, 64][level as usize] }
pub fn launcher_icons(level: u8) -> usize { [256, 128, 64, 24][level as usize] }
pub fn startup_ms(level: u8) -> u32 { [1000, 2000, 4000, 7000][level as usize] }

/// Only call from a dedicated maintenance thread, never an input or rendering thread.
pub fn worker(eco: bool) {
    unsafe {
        let h = GetCurrentThread();
        let bit = if eco { THREAD_POWER_THROTTLING_EXECUTION_SPEED } else { 0 };
        let state = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: bit, StateMask: bit,
        };
        SetThreadInformation(h, ThreadPowerThrottling, (&raw const state).cast(), size_of_val(&state) as u32);
        SetThreadPriority(h, if eco { THREAD_PRIORITY_BELOW_NORMAL } else { THREAD_PRIORITY_NORMAL });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edges_and_release_delay() {
        assert_eq!([74,75,84,85,92,93].map(band), [0,1,1,2,2,3]);
        let mut p = Policy::default();
        p.step(0, 93);
        for _ in 0..4 { p.step(0, 89); assert_eq!(p.current, CRITICAL); }
        p.step(0, 89);
        assert_eq!(p.current, ECO);
    }
    #[test]
    fn sustained_load_not_a_cpu_spike() {
        let mut p = Policy::default();
        for _ in 0..9 { p.step(90, 50); }
        assert!(!p.cooling);
        p.step(75, 50);
        assert!(p.cooling && p.current == ECO);
        for _ in 0..19 { p.step(55, 50); }
        assert!(p.cooling);
        p.step(55, 50);
        assert!(!p.cooling);
    }
    #[test]
    fn budgets_fall_and_spacing_increases() {
        for n in 1..=CRITICAL {
            assert!(start_icons(n) < start_icons(n-1));
            assert!(launcher_icons(n) < launcher_icons(n-1));
            assert!(startup_ms(n) > startup_ms(n-1));
        }
    }
}
