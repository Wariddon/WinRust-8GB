//! The best K of a union are contained in the union of the best K of each shard.
//! Keep record number as the last comparison key, so scheduling cannot affect ties.
use super::{Ent, Index, contains_ci, bigram_mask};
use rayon::prelude::*;
use std::{collections::BinaryHeap, sync::OnceLock};

const K: usize = 1000;
// Index names are limited to u16 bytes before lowercasing.
type Hit = (u8, u8, u32, u32);

#[derive(Default)]
pub(super) struct Best {
    pub hits: BinaryHeap<Hit>,
    pub total: usize,
}

impl Best {
    fn offer(&mut self, hit: Hit) {
        if self.hits.len() < K {
            self.hits.push(hit);
        } else if hit < *self.hits.peek().unwrap() {
            *self.hits.peek_mut().unwrap() = hit;
        }
    }

    fn merge(mut self, other: Self) -> Self {
        self.total += other.total;
        for hit in other.hits {
            self.offer(hit);
        }
        self
    }
}

fn shard(idx: &Index, entries: &[Ent], offset: usize, terms: &[String], keep: &impl Fn(u32) -> bool) -> Best {
    let mut best = Best::default();
    let first = terms[0].as_bytes();
    // Lowercasing an ASCII name can never produce a non-ASCII query term.
    let ascii_terms = terms.iter().all(|t| t.is_ascii());
    let required = terms.iter().fold(0, |bits, t| bits | bigram_mask(t));
    let base = idx.base();
    let masks = &idx.bigrams[offset..offset + entries.len()];
    let mut check = |i: usize, e: &Ent| {
        if e.meta == 0 {
            return;
        }
        let name = idx.name_with_base(base, e);
        let lower;
        let bytes = if name.is_ascii() {
            if !ascii_terms || !terms.iter().all(|t| contains_ci(name, t)) {
                return;
            }
            name.as_bytes()
        } else {
            lower = name.to_lowercase();
            if !terms.iter().all(|t| lower.contains(t)) {
                return;
            }
            lower.as_bytes()
        };
        if !keep((offset + i) as u32) { return; }
        let prefix = bytes
            .get(..first.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(first));
        let rank = if !prefix {
            2
        } else if bytes.len() == first.len() {
            0
        } else {
            1
        };
        let ext = &bytes[bytes.len().saturating_sub(4)..];
        let app = ext.eq_ignore_ascii_case(b".lnk") || ext.eq_ignore_ascii_case(b".exe");
        best.total += 1;
        best.offer((!app as u8, rank, bytes.len() as u32, (offset + i) as u32));
    };
    if ascii_terms {
        // With selective terms most blocks have no candidates. A fixed-width
        // reduction lets the compiler compare several masks at a time.
        let mut start = 0;
        if required.count_ones() >= 5 {
            for block in masks.as_chunks::<8>().0 {
                if block.iter().fold(false, |any, m| any | (m & required == required)) {
                    for (j, &m) in block.iter().enumerate() {
                        if m & required == required { check(start + j, &entries[start + j]); }
                    }
                }
                start += block.len();
            }
        }
        for i in start..masks.len() {
            if masks[i] & required == required { check(i, &entries[i]); }
        }
    } else {
        // Shards can share a bitmap word. Visit each record only in its own range.
        let end = offset + entries.len();
        for word in offset / 64..end.div_ceil(64) {
            let mut bits = idx.non_ascii[word];
            while bits != 0 {
                let rec = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if rec >= offset && rec < end {
                    let i = rec - offset;
                    if masks[i] & required == required { check(i, &entries[i]); }
                }
            }
        }
    }
    best
}

pub(super) fn scan(idx: &Index, terms: &[String], workers: usize, keep: impl Fn(u32) -> bool + Sync) -> Best {
    if terms.is_empty() || idx.ents.is_empty() {
        return Best::default();
    }
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    if workers > 1 {
        let pool = POOL.get_or_init(|| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(super::budget::capacity())
                .thread_name(|i| format!("rs-query-{i}"))
                .build()
                .ok()
        });
        if let Some(pool) = pool {
            let chunk = idx.ents.len().div_ceil(workers);
            return pool.install(|| {
                idx.ents
                    .par_chunks(chunk)
                    .enumerate()
                    .map(|(i, group)| shard(idx, group, i * chunk, terms, &keep))
                    .reduce_with(Best::merge)
                    .unwrap_or_default()
            });
        }
    }
    shard(idx, &idx.ents, 0, terms, &keep)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cutoff_matches_full_sort_even_with_ties() {
        let mut idx = Index::new();
        let mut expected = Vec::new();
        for i in 1..=9207 {
            let (name, tier, rank) = match i % 17 {
                0 => ("RePoRt.EXE", 0, 1),
                1 => ("Other REPORT.lnk", 0, 2),
                2 => ("Report", 1, 0),
                _ => ("report-2026.txt", 1, 1),
            };
            idx.insert(i, 0, name);
            expected.push((tier, rank, name.len() as u32, i as u32));
        }
        expected.sort_unstable();
        for w in 1..=4 {
            let result = scan(&idx, &["report".into()], w, |_| true);
            assert_eq!(result.total, expected.len());
            assert_eq!(result.hits.into_sorted_vec(), expected[..K]);
        }
    }

    #[test]
    fn unicode_and_empty_queries() {
        let mut idx = Index::new();
        assert_eq!(scan(&idx, &["a".into()], 4, |_| true).total, 0);
        idx.insert(1, 0, "ไทยÜ.X");
        idx.insert(2, 0, "ไทยY");
        assert_eq!(scan(&idx, &[], 1, |_| true).total, 0);
        assert_eq!(scan(&idx, &["ไทย".into(), "ü".into()], 2, |_| true).total, 1);
    }
}
