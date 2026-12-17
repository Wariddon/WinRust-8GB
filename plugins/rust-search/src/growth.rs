//! Detect sustained private commit growth. This is a hint for investigation,
//! not a proof of a leak. Process lifetime is part of the identity.
use super::{Duration, HashMap, Instant, Snapshot};
use std::collections::VecDeque;

const MIB: usize = 1 << 20;
const WINDOW: usize = 11;
const REPEAT: Duration = Duration::from_secs(3600);

#[derive(Default)]
struct History {
    samples: VecDeque<usize>,
    warned: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Trends {
    last: Option<Instant>,
    histories: HashMap<(u32, u64), History>,
}

impl Trends {
    pub(super) fn due(&self, now: Instant) -> bool {
        self.last.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(60))
    }

    pub(super) fn observe(&mut self, now: Instant, samples: &Snapshot, mut warn: impl FnMut(u32, &str, usize, usize)) {
        if !self.due(now) {
            return;
        }
        if self.last.replace(now).is_some_and(|t| now.duration_since(t) > Duration::from_secs(90)) {
            self.histories.clear();
        }
        self.histories.retain(|id, _| samples.get(id).is_some_and(|(_, _, bytes)| *bytes != 0));
        for (&id, (name, _, bytes)) in samples {
            if *bytes == 0 {
                continue;
            }
            let h = self.histories.entry(id).or_default();
            let values = &mut h.samples;
            if values.len() == WINDOW {
                values.pop_front();
            }
            values.push_back(*bytes);
            if values.len() != WINDOW || bytes.saturating_sub(values[0]) < 128 * MIB
                || h.warned.is_some_and(|t| now.duration_since(t) < REPEAT) {
                continue;
            }
            let mut rises = 0;
            let mut dips = 0;
            for (a, b) in values.iter().zip(values.iter().skip(1)) {
                rises += usize::from(b.saturating_sub(*a) >= 4 * MIB);
                dips += usize::from(a.saturating_sub(*b) >= 16 * MIB);
            }
            if rises >= 8 && dips == 0 {
                h.warned = Some(now);
                warn(id.0, name, values[0], *bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay(series: impl Fn(usize) -> usize, restart: bool, gap: bool) -> Vec<usize> {
        let mut tracker = Trends::default();
        let start = Instant::now();
        let mut warnings = Vec::new();
        for i in 0..=16 {
            let birth = u64::from(restart && i >= 8);
            let snapshot = HashMap::from([((42, birth), ("app.exe".into(), 0, series(i) * MIB))]);
            let t = start + Duration::from_secs(60 * (i as u64 + u64::from(gap && i >= 8)));
            tracker.observe(t, &snapshot, |_, _, _, _| warnings.push(i));
            assert!(!tracker.due(t));
        }
        warnings
    }

    #[test]
    fn reuses_gaps_and_cooldown() {
        let rise = |i| 50 + i * 16;
        assert_eq!(replay(rise, false, false), [10]);
        assert!(replay(rise, true, false).is_empty());
        assert!(replay(rise, false, true).is_empty());
        assert!(replay(|i| if i == 8 { 0 } else { rise(i) }, false, false).is_empty());
        assert!(replay(|i| 20 + 200 * (i % 3), false, false).is_empty());
    }

    #[test]
    #[ignore = "run with bench-8gb/policy.py"]
    fn compare() {
        // Labels describe simulated behavior. Include a slow leak and a
        // legitimate growing cache to expose the ambiguity of using commit alone.
        let mut gate = super::super::Gate::default();
        let start = Instant::now();
        let mut hits = Vec::new();
        let mut baseline_spikes = 0;
        let mut trends = Trends::default();
        for i in 0..=16usize {
            let t = start + Duration::from_secs(60 * i as u64);
            let mut snapshot = Snapshot::new();
            for id in 0..240u32 {
                let v = match id % 12 {
                    0 => 20 * i,
                    1 => 15 * i + i % 2,
                    2 => 19 * (i - i / 5),
                    3 => 3 * i, // slow leak
                    4 => 0,
                    5 => 400 * usize::from(i >= 3),
                    6 => 120 * (i % 3),
                    7 => 20 * i.min(5),
                    8 => 30 * i, // PID reuse
                    9 => 40 * (i % 6),
                    10 => 20 * i, // cache, same trace as 0
                    _ => 250 * usize::from(i == 6),
                };
                let birth = u64::from(id % 12 == 8 && i >= 8);
                snapshot.insert((id, birth), ("fixture".to_owned(), 0, (50 + v) * MIB));
            }
            baseline_spikes += usize::from(gate.trigger(t, 35, 76));
            trends.observe(t, &snapshot, |pid, _, _, _| hits.push((pid, i)));
        }
        assert_eq!(baseline_spikes, 0);
        hits.sort_unstable();
        let tp = hits.iter().filter(|(pid, _)| pid % 12 < 4).count();
        let fp = hits.len() - tp;
        assert_eq!((tp, fp), (60, 20));
        let mut before_ns = Vec::new();
        let mut after_ns = Vec::new();
        let mut live = Trends::default();
        for i in 0..24 {
            let t = start + Duration::from_secs(i * 60);
            let begin = Instant::now();
            std::hint::black_box(gate.trigger(t, 35, 76));
            before_ns.push(begin.elapsed().as_nanos());
            let begin = Instant::now();
            std::hint::black_box(gate.trigger(t, 35, 76));
            live.observe(t, &super::super::snapshot(), |_, _, _, _| {});
            after_ns.push(begin.elapsed().as_nanos());
        }
        println!("AB_GROWTH {baseline_spikes} {tp} {fp} {} {before_ns:?} {after_ns:?}", hits[0].1);
    }
}
