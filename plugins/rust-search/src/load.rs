//! GetSystemTimes includes idle ticks in kernel time. Never use time since boot as a CPU sample.
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::{
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::GetSystemTimes,
    },
};

pub fn ticks(t: FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

#[derive(Default)]
pub struct Sampler(Option<(u64, u64)>);

impl Sampler {
    pub fn sample(&mut self) -> (u32, u32) {
        let mut mem = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        let (mut idle, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe {
            GlobalMemoryStatusEx(&mut mem);
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
                self.0 = None;
                return (0, mem.dwMemoryLoad);
            }
        }
        (
            self.update(ticks(idle), ticks(kernel) + ticks(user)),
            mem.dwMemoryLoad,
        )
    }

    fn update(&mut self, idle: u64, total: u64) -> u32 {
        let Some((i, t)) = self.0.replace((idle, total)) else {
            return 0;
        };
        let dt = total.saturating_sub(t);
        let busy = dt.saturating_sub(idle.saturating_sub(i));
        (busy.saturating_mul(100) / dt.max(1)) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_deltas_count() {
        let mut s = Sampler::default();
        assert_eq!(s.update(500, 2000), 0);
        assert_eq!(s.update(520, 2100), 80);
        assert_eq!(s.update(520, 2100), 0);
        assert_eq!(s.update(0, 100), 0);
    }
}
