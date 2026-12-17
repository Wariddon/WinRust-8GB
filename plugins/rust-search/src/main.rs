// rs [-d X] <term>...   search file names on an NTFS volume (reads the MFT; needs an admin shell).
// rs [-d X] --serve     keep the index in memory, follow the USN journal, answer queries over a named pipe.
// With a server running, `rs <term>` answers in milliseconds; without one it scans the volume itself.
// rs --install / --uninstall   (admin) run the server at every boot as a SYSTEM scheduled task.
use std::{
    env,
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    mem::{size_of, ManuallyDrop},
    os::windows::io::FromRawHandle,
    path::PathBuf,
    ptr,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
mod common;
mod budget;
mod candidates;
mod mapped;
#[cfg(test)]
mod index_ab;
mod load;
use common::*;
use winrust_common::search::{Exclude, REQUEST_MAX, ask_excluding, excludes, parse_excludes};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES},
    Storage::FileSystem::*,
    System::{IO::DeviceIoControl, Ioctl::*, Pipes::*},
};

/// Compact file index. MFT record numbers address slots directly. Only the
/// in-memory representation is packed. RSIDX001 keeps its 12-byte disk slots.
#[derive(Clone, Copy, Default)]
struct Ent {
    off: u32,
    meta: u32,
}

const _: () = assert!(size_of::<Ent>() == 8);
const WIDE: u32 = 0xf000_0000; // low 28 bits cover every possible slot, up to MAX_REC

#[derive(Default)]
struct Metadata {
    // Inline: 24-bit parent and byte length 1..239. Larger values are lossless.
    // Vacant overflow cells link to the next free cell to bound rename churn.
    wide: Vec<(u32, u16)>,
    free: Option<u32>,
}

impl Metadata {
    fn pack(&mut self, parent: u32, len: u16) -> u32 {
        if len == 0 { return 0; }
        if parent < 1 << 24 && len < 240 {
            return parent | (len as u32) << 24;
        }
        if let Some(i) = self.free {
            let cell = &mut self.wide[i as usize];
            self.free = cell.0.checked_sub(1);
            *cell = (parent, len);
            return WIDE | i;
        }
        let i = self.wide.len();
        assert!(i < MAX_REC);
        self.wide.push((parent, len));
        WIDE | i as u32
    }

    #[inline]
    fn unpack(&self, meta: u32) -> (u32, u16) {
        if meta < WIDE {
            (meta & 0x00ff_ffff, (meta >> 24) as u16)
        } else {
            self.wide[(meta & !WIDE) as usize]
        }
    }

    fn release(&mut self, meta: u32) -> usize {
        let len = self.unpack(meta).1;
        if meta >= WIDE {
            let i = meta & !WIDE;
            self.wide[i as usize] = (self.free.map_or(0, |next| next + 1), 0);
            self.free = Some(i);
        }
        len as usize
    }
}

#[derive(Default)]
struct Index {
    ents: Vec<Ent>,
    metadata: Metadata,
    // One bit per record for skipping ASCII-only names on Unicode queries.
    non_ascii: Vec<u64>,
    // Snapshot names are immutable. All journal changes append to the owned tail.
    prefix: Option<Box<dyn AsRef<[u8]> + Send + Sync>>,
    split: usize,
    arena: Vec<u8>,
    // Derived in memory only. Old snapshots remain valid in both directions.
    bigrams: Vec<u32>,
    live: usize,
    garbage: usize, // arena bytes owned by deleted/renamed entries
}

const MAGIC: &[u8; 8] = b"RSIDX001";
const REC_MASK: u64 = (1 << 48) - 1;
const MAX_REC: usize = 1 << 28; // ignore absurd record numbers rather than allocating for them

/// One bit per distinct two-byte hash. A missing bit rules out a match.
/// Collisions only admit extra candidates, which still get an exact check.
/// Unicode uses the same whole-name lowercasing as the matcher.
fn bigram_mask(text: &str) -> u32 {
    name_filter(text).0
}

fn name_filter(text: &str) -> (u32, bool) {
    let folded;
    let ascii = text.is_ascii();
    let bytes = if ascii {
        text.as_bytes()
    } else {
        folded = text.to_lowercase();
        folded.as_bytes()
    };
    let mut mask = 0u32;
    for w in bytes.windows(2) {
        let key = u16::from_le_bytes([w[0].to_ascii_lowercase(), w[1].to_ascii_lowercase()]) as u32;
        mask |= 1 << (key.wrapping_mul(0x9e37_79b1) >> 27);
    }
    (mask, !ascii)
}

impl Index {
    fn new() -> Self {
        Self::default()
    }

    fn len(&self) -> usize {
        self.live
    }

    fn mark_unicode(bits: &mut [u64], rec: usize, unicode: bool) {
        let flag = 1u64 << (rec % 64);
        let word = &mut bits[rec / 64];
        if unicode { *word |= flag; } else { *word &= !flag; }
    }

    fn insert(&mut self, frn: u64, parent: u64, name: &str) {
        let rec = (frn & REC_MASK) as usize;
        if rec >= MAX_REC || name.len() > u16::MAX as usize {
            return;
        }
        if self.split + self.arena.len() + name.len() > u32::MAX as usize {
            self.compact();
            if self.arena.len() + name.len() > u32::MAX as usize {
                return;
            }
        }
        if rec >= self.ents.len() {
            // grow in fixed chunks: after shrink() a doubling Vec would double the whole index
            if rec >= self.ents.capacity() {
                let additional = rec + 1 - self.ents.len() + (1 << 16);
                self.ents.reserve_exact(additional);
                self.bigrams.reserve_exact(additional);
            }
            self.ents.resize(rec + 1, Ent::default());
            self.bigrams.resize(rec + 1, 0);
            self.non_ascii.resize(rec / 64 + 1, 0);
        }
        let old = self.metadata.release(self.ents[rec].meta);
        if old > 0 {
            self.garbage += old;
        } else {
            self.live += 1;
        }
        if self.arena.capacity() - self.arena.len() < name.len() {
            self.arena.reserve_exact(1 << 20);
        }
        let off = (self.split + self.arena.len()) as u32;
        self.arena.extend_from_slice(name.as_bytes());
        let (mask, unicode) = name_filter(name);
        self.bigrams[rec] = mask;
        Self::mark_unicode(&mut self.non_ascii, rec, unicode);
        let meta = self.metadata.pack((parent & REC_MASK) as u32, name.len() as u16);
        self.ents[rec] = Ent { off, meta };
        // a dead name is kept until it is an eighth of the arena (was a third: ~4 MB held for nothing on a busy disk)
        if self.garbage > (2 << 20) && self.garbage * 8 > self.split + self.arena.len() {
            self.compact();
        }
    }

    fn remove(&mut self, frn: u64) {
        let rec = (frn & REC_MASK) as usize;
        if let Some(e) = self.ents.get_mut(rec) {
            if e.meta != 0 {
                self.garbage += self.metadata.release(e.meta);
                e.meta = 0;
                self.bigrams[rec] = 0;
                Self::mark_unicode(&mut self.non_ascii, rec, false);
                self.live -= 1;
            }
        }
    }

    fn base(&self) -> &[u8] {
        self.prefix.as_deref().map_or(&[], AsRef::as_ref)
    }

    fn name(&self, e: &Ent) -> &str {
        self.name_with_base(self.base(), e)
    }

    #[inline]
    fn name_with_base<'a>(&'a self, base: &'a [u8], e: &Ent) -> &'a str {
        let start = e.off as usize;
        let len = self.metadata.unpack(e.meta).1 as usize;
        let bytes = if start < self.split {
            &base[start..start + len]
        } else {
            &self.arena[start - self.split..start - self.split + len]
        };
        // SAFETY: validated on load, never split across buffers, inserts come from &str.
        unsafe { std::str::from_utf8_unchecked(bytes) }
    }

    /// (parent record, name) of a live record.
    fn get(&self, rec: u32) -> Option<(u32, &str)> {
        self.ents.get(rec as usize).filter(|e| e.meta != 0).map(|e| (self.metadata.unpack(e.meta).0, self.name(e)))
    }

    fn compact(&mut self) {
        let base = self.prefix.as_deref().map_or(&[][..], AsRef::as_ref);
        let mut arena = Vec::with_capacity((self.split + self.arena.len()).saturating_sub(self.garbage));
        for e in self.ents.iter_mut().filter(|e| e.meta != 0) {
            let s = e.off as usize;
            let off = arena.len() as u32;
            let (src, pos) = if s < self.split { (base, s) } else { (self.arena.as_slice(), s - self.split) };
            arena.extend_from_slice(&src[pos..pos + self.metadata.unpack(e.meta).1 as usize]);
            e.off = off;
        }
        self.prefix = None;
        self.split = 0;
        self.arena = arena;
        self.garbage = 0;
    }

    /// Snapshot file: header, then the slots, then the name arena. `jid`/`usn` = the journal position the
    /// snapshot is consistent with, so a later run can replay only what changed since.
    fn write_to(&self, w: &mut impl Write, jid: u64, usn: i64) -> io::Result<()> {
        w.write_all(MAGIC)?;
        for v in [jid, usn as u64, self.ents.len() as u64, (self.split + self.arena.len()) as u64, self.live as u64] {
            w.write_all(&v.to_le_bytes())?;
        }
        for e in &self.ents {
            let (parent, len) = self.metadata.unpack(e.meta);
            w.write_all(&parent.to_le_bytes())?;
            w.write_all(&e.off.to_le_bytes())?;
            w.write_all(&len.to_le_bytes())?;
            w.write_all(&[0, 0])?;
        }
        w.write_all(self.base())?;
        w.write_all(&self.arena)
    }

    /// Inverse of write_to. None for anything that is not a fully consistent snapshot: the arena is read
    /// back through `from_utf8_unchecked`, so every live name is re-validated here.
    fn read_from(b: &[u8]) -> Option<(Index, u64, i64)> {
        let (mut idx, jid, usn, names) = Self::decode(b)?;
        idx.arena = names.to_vec();
        Some((idx, jid, usn))
    }

    fn decode(b: &[u8]) -> Option<(Index, u64, i64, &[u8])> {
        const HEADER: usize = 8 + 5 * 8;
        if b.len() < HEADER || &b[..8] != MAGIC {
            return None;
        }
        let num = |i: usize| u64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap());
        let (jid, usn, n_ents, arena_len, live) = (num(0), num(1) as i64, num(2) as usize, num(3) as usize, num(4) as usize);
        if n_ents > MAX_REC || arena_len > u32::MAX as usize || b.len() != HEADER + n_ents * 12 + arena_len {
            return None;
        }
        let arena = &b[HEADER + n_ents * 12..];
        let (mut ents, mut seen, mut used) = (Vec::with_capacity(n_ents), 0usize, 0usize);
        let mut bigrams = vec![0; n_ents];
        let mut metadata = Metadata::default();
        let mut non_ascii = vec![0; n_ents.div_ceil(64)];
        for c in b[HEADER..HEADER + n_ents * 12].as_chunks::<12>().0 {
            let parent = u32::from_le_bytes(c[0..4].try_into().unwrap());
            let off = u32::from_le_bytes(c[4..8].try_into().unwrap());
            let len = u16::from_le_bytes(c[8..10].try_into().unwrap());
            if len > 0 {
                let bytes = arena.get(off as usize..off as usize + len as usize)?;
                let name = std::str::from_utf8(bytes).ok()?;
                let (mask, unicode) = name_filter(name);
                bigrams[ents.len()] = mask;
                if unicode { Self::mark_unicode(&mut non_ascii, ents.len(), true); }
                seen += 1;
                used += len as usize;
            }
            ents.push(Ent { off, meta: metadata.pack(parent, len) });
        }
        if seen != live || used > arena_len {
            return None;
        }
        Some((Index { ents, metadata, non_ascii, bigrams, live, garbage: arena_len - used, ..Index::default() }, jid, usn, arena))
    }

    /// Drop the slack left by growth; call once after the initial scan.
    fn shrink(&mut self) {
        self.compact();
        self.ents.shrink_to_fit();
        self.bigrams.shrink_to_fit();
        self.non_ascii.shrink_to_fit();
        self.arena.shrink_to_fit();
    }
}
const SHOW: usize = 100;

fn open_volume(drive: char) -> Result<HANDLE, String> {
    let path: Vec<u16> = format!("\\\\.\\{drive}:").encode_utf16().chain([0]).collect();
    let h = unsafe {
        CreateFileW(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, ptr::null(), OPEN_EXISTING, 0, ptr::null_mut())
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(format!(
            "cannot open {drive}: (error {}). Run from an elevated (admin) shell; volume must be NTFS.",
            unsafe { GetLastError() }
        ));
    }
    Ok(h)
}

/// Calls f(frn, parent frn, reason, name) for each USN_RECORD_V2 in an ioctl reply (first 8 bytes = next cursor).
fn records(b: &[u8], mut f: impl FnMut(u64, u64, u32, String)) {
    let mut off = 8;
    while off + 60 <= b.len() {
        let r = &b[off..];
        let len = u32::from_le_bytes(r[0..4].try_into().unwrap()) as usize;
        if len == 0 || u16::from_le_bytes(r[4..6].try_into().unwrap()) != 2 {
            break; // only V2 (NTFS)
        }
        let frn = u64::from_le_bytes(r[8..16].try_into().unwrap());
        let parent = u64::from_le_bytes(r[16..24].try_into().unwrap());
        let reason = u32::from_le_bytes(r[40..44].try_into().unwrap());
        let nlen = u16::from_le_bytes(r[56..58].try_into().unwrap()) as usize;
        let noff = u16::from_le_bytes(r[58..60].try_into().unwrap()) as usize;
        let name: Vec<u16> = r[noff..noff + nlen].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        f(frn, parent, reason, String::from_utf16_lossy(&name));
        off += len;
    }
}

fn scan(h: HANDLE) -> Result<Index, String> {
    let mut idx = Index::new();
    let mut med = MFT_ENUM_DATA_V0 { StartFileReferenceNumber: 0, LowUsn: 0, HighUsn: i64::MAX };
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let mut n = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h,
                FSCTL_ENUM_USN_DATA,
                &med as *const _ as _,
                size_of::<MFT_ENUM_DATA_V0>() as u32,
                buf.as_mut_ptr() as _,
                buf.len() as u32,
                &mut n,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let e = unsafe { GetLastError() };
            return if e == ERROR_HANDLE_EOF {
                idx.shrink();
                Ok(idx)
            } else { Err(format!("FSCTL_ENUM_USN_DATA failed (error {e})")) };
        }
        let b = &buf[..n as usize];
        med.StartFileReferenceNumber = u64::from_le_bytes(b[..8].try_into().unwrap());
        records(b, |frn, parent, _, name| {
            idx.insert(frn, parent, &name);
        });
    }
}

fn journal(h: HANDLE) -> Result<USN_JOURNAL_DATA_V0, String> {
    let mut j: USN_JOURNAL_DATA_V0 = unsafe { std::mem::zeroed() };
    let mut n = 0u32;
    let query = |j: &mut USN_JOURNAL_DATA_V0, n: &mut u32| unsafe {
        DeviceIoControl(h, FSCTL_QUERY_USN_JOURNAL, ptr::null(), 0, j as *mut _ as _, size_of::<USN_JOURNAL_DATA_V0>() as u32, n, ptr::null_mut()) != 0
    };
    if query(&mut j, &mut n) {
        return Ok(j);
    }
    let err = unsafe { GetLastError() };
    if err != ERROR_JOURNAL_NOT_ACTIVE {
        return Err(format!("USN journal not available (error {err})"));
    }
    // A drive nobody asked for one yet (a games or data disk) has none and the search used to give up on it. Made with
    // Windows' own default size (32 MB, grown 8 MB at a time), as its indexer would; nothing else on the drive changes.
    let create = CREATE_USN_JOURNAL_DATA { MaximumSize: 32 << 20, AllocationDelta: 8 << 20 };
    let made = unsafe { DeviceIoControl(h, FSCTL_CREATE_USN_JOURNAL, &create as *const _ as _, size_of::<CREATE_USN_JOURNAL_DATA>() as u32, ptr::null_mut(), 0, &mut n, ptr::null_mut()) != 0 };
    if !made || !query(&mut j, &mut n) {
        return Err(format!("USN journal not available and could not be made (error {})", unsafe { GetLastError() }));
    }
    Ok(j)
}

/// The live index plus the journal position it is consistent with. Index and position change together
/// under one lock, so a snapshot taken under that lock can always be resumed from `usn`.
struct Shared {
    idx: Index,
    jid: u64,
    usn: i64,
    dirty: bool, // changed since the last snapshot
}

/// Applies journal changes to the shared index. Returns only when the journal can no longer be followed.
fn tail(drive: char, sh: &Mutex<Shared>) {
    let h = match open_volume(drive) {
        Ok(h) => h,
        Err(e) => return eprintln!("{e}"),
    };
    let mask = USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE | USN_REASON_RENAME_NEW_NAME;
    let mut buf = vec![0u8; 1 << 16];
    let (jid, mut usn) = {
        let g = sh.lock().unwrap();
        (g.jid, g.usn)
    };
    loop {
        let rd = READ_USN_JOURNAL_DATA_V0 { StartUsn: usn, ReasonMask: mask, ReturnOnlyOnClose: 0, Timeout: 1, BytesToWaitFor: 1, UsnJournalID: jid };
        let mut n = 0u32;
        let ok = unsafe {
            DeviceIoControl(h, FSCTL_READ_USN_JOURNAL, &rd as *const _ as _, size_of::<READ_USN_JOURNAL_DATA_V0>() as u32, buf.as_mut_ptr() as _, buf.len() as u32, &mut n, ptr::null_mut())
        };
        if ok == 0 {
            eprintln!("journal read failed (error {}); rebuilding the index", unsafe { GetLastError() });
            unsafe { CloseHandle(h) };
            return;
        }
        let b = &buf[..n as usize];
        usn = i64::from_le_bytes(b[..8].try_into().unwrap());
        let _priority = budget::background();
        let mut g = sh.lock().unwrap();
        if b.len() > 8 {
            records(b, |frn, parent, reason, name| {
                if reason & USN_REASON_FILE_DELETE != 0 {
                    g.idx.remove(frn);
                } else {
                    g.idx.insert(frn, parent, &name);
                }
            });
            g.dirty = true;
        }
        g.usn = usn;
    }
}

fn next_backoff(cur_secs: u64, ran: Duration) -> u64 {
    if ran >= Duration::from_secs(60) { 15 } else { (cur_secs * 2).min(120) }
}

/// Keeps the index current for as long as the process lives: follow the journal, and when that is no
/// longer possible (journal wrapped past us, recreated, volume remounted) index from scratch and go on.
fn maintain(drive: char, sh: Arc<Mutex<Shared>>) {
    let mut backoff = 15u64;
    loop {
        let t0 = Instant::now();
        tail(drive, &sh);
        backoff = next_backoff(backoff, t0.elapsed());
        thread::sleep(Duration::from_secs(backoff)); // never spin or hammer a resetting disk
        loop {
            match open_volume(drive).and_then(|h| {
                // cursor first, then scan: nothing is missed
                let _priority = budget::background();
                let r = journal(h).and_then(|j| scan(h).map(|idx| (idx, j)));
                unsafe { CloseHandle(h) };
                r
            }) {
                Ok((idx, j)) => {
                    *sh.lock().unwrap() = Shared { idx, jid: j.UsnJournalID, usn: j.NextUsn, dirty: true };
                    eprintln!("index rebuilt");
                    break;
                }
                Err(e) => {
                    backoff = (backoff * 2).min(120);
                    eprintln!("rebuild failed: {e}; retrying in {backoff}s");
                    thread::sleep(Duration::from_secs(backoff));
                }
            }
        }
    }
}

/// Per-drive snapshot path. Under the account's own LOCALAPPDATA: for the SYSTEM service that is its private
/// profile, so other users cannot read a listing of every file name on the disk.
fn index_path(drive: char) -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("rs-search").join(format!("index-{drive}.bin")))
}

/// The saved index and the journal position to resume from, if it still fits this volume's journal.
fn load_saved(drive: char, j: &USN_JOURNAL_DATA_V0) -> Option<(Index, i64)> {
    let (idx, jid, usn) = mapped::load(&index_path(drive)?)?;
    (jid == j.UsnJournalID && usn >= j.FirstUsn && usn <= j.NextUsn).then_some((idx, usn))
}

/// Writes the snapshot (temp file + rename, so a crash never leaves a torn file) if anything changed.
fn save(drive: char, sh: &Mutex<Shared>) {
    let Some(path) = index_path(drive) else { return };
    let mut g = sh.lock().unwrap();
    if !g.dirty {
        return;
    }
    let tmp = path.with_extension("tmp");
    let r = fs::create_dir_all(path.parent().unwrap()).and_then(|_| {
        let mut w = BufWriter::new(File::create(&tmp)?);
        g.idx.write_to(&mut w, g.jid, g.usn)?;
        w.flush()?;
        drop(w);
        mapped::publish(&mut g.idx, &tmp, &path)
    });
    match r {
        Ok(()) => g.dirty = false,
        Err(e) => eprintln!("cannot save index to {}: {e}", path.display()),
    }
}

const SAVE_EVERY: Duration = Duration::from_secs(600);

fn full_path(idx: &Index, drive: char, mut rec: u32) -> String {
    let mut parts = Vec::new();
    // depth cap guards against cycles in a corrupt index
    while let Some((parent, name)) = idx.get(rec) {
        parts.push(name);
        rec = parent;
        if parts.len() > 256 {
            break;
        }
    }
    parts.reverse();
    format!("{drive}:\\{}", parts.join("\\"))
}

/// Case-insensitive `name.contains(t)` for an already-lowercase `t`. Names are scanned millions of times
/// per query, so the ASCII case (nearly all names) must not allocate.
fn contains_ci(name: &str, t: &str) -> bool {
    if name.is_ascii() && t.is_ascii() {
        let (h, n) = (name.as_bytes(), t.as_bytes());
        if n.is_empty() {
            return true;
        }
        if n.len() > h.len() {
            return false;
        }
        // hand-rolled: the first-byte test rejects almost every position without a call
        'at: for i in 0..=h.len() - n.len() {
            if h[i].to_ascii_lowercase() != n[0] {
                continue;
            }
            for j in 1..n.len() {
                if h[i + j].to_ascii_lowercase() != n[j] {
                    continue 'at;
                }
            }
            return true;
        }
        false
    } else {
        name.to_lowercase().contains(t)
    }
}

/// A record the user's exclusions hide: its path's names are compared on the way up to the root, no String is built.
fn excluded(idx: &Index, drive: char, mut rec: u32, rules: &[Exclude]) -> bool {
    let mut names = Vec::with_capacity(16);
    while let Some((parent, name)) = idx.get(rec) {
        names.push(name);
        rec = parent;
        if names.len() > 256 {
            break;
        }
    }
    names.reverse();
    rules.iter().any(|r| r.hides(drive, &names))
}

/// Ranked paths (exact name, then name starts with first term, then the rest; shorter names first) and total hit count.
/// Exclusions must run before counting and pruning the per-shard top candidates.
fn query(idx: &Index, drive: char, terms: &[String], rules: &[Exclude]) -> (Vec<String>, usize) {
    query_with_limit(idx, drive, terms, budget::workers(idx.ents.len()), rules)
}

fn query_with_limit(idx: &Index, drive: char, terms: &[String], workers: usize, rules: &[Exclude]) -> (Vec<String>, usize) {
    let candidates::Best { hits, total } = candidates::scan(idx, terms, workers, |rec| {
        rules.is_empty() || !excluded(idx, drive, rec, rules)
    });
    // Order: Start Menu apps, other shortcuts (.lnk), .exe files, everything else; inside a tier by name match rank;
    // ties: OS component stores (WinSxS, WindowsApps) last, then shorter paths first.
    let mut paths: Vec<(u8, u8, u8, usize, String)> = hits
        .into_iter()
        .map(|(_, rank, _, f)| {
            let p = full_path(idx, drive, f);
            let l = p.to_lowercase();
            let tier = if l.ends_with(".lnk") { if l.contains(START_MENU) { 0 } else { 1 } } else if l.ends_with(".exe") { 2 } else { 3 };
            let junk = JUNK.iter().any(|j| l.contains(j)) as u8;
            (tier, rank, junk, p.len(), p)
        })
        .collect();
    paths.sort_unstable();
    (paths.into_iter().take(SHOW).map(|t| t.4).collect(), total)
}

const START_MENU: &str = "\\start menu\\programs\\";

const JUNK: [&str; 2] = ["\\winsxs\\", "\\windowsapps\\"];

fn render(idx: &Index, drive: char, terms: &[String], rules: &[Exclude]) -> String {
    let (paths, total) = query(idx, drive, terms, rules);
    let mut out = paths.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    if total > SHOW {
        out += &format!("... {} more\n", total - SHOW);
    }
    out
}

/// Pipe security: only SYSTEM, Administrators and `allow` (a user SID) get access. None = Windows' default for a pipe
/// (full control for SYSTEM, Administrators and the owner; others may read but cannot send a query).
fn pipe_security(allow: Option<&str>) -> Result<Option<SECURITY_ATTRIBUTES>, String> {
    let Some(sid) = allow else { return Ok(None) };
    let sddl: Vec<u16> = format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{sid})").encode_utf16().chain([0]).collect();
    let mut sd = ptr::null_mut();
    let ok = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, ptr::null_mut()) };
    if ok == 0 {
        return Err(format!("bad --allow SID (error {})", unsafe { GetLastError() }));
    }
    // sd is intentionally never freed: it lives as long as the pipe, i.e. the process
    Ok(Some(SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 }))
}

fn serve(drive: char, allow: Option<String>) -> Result<(), String> {
    budget::start();
    let sa = pipe_security(allow.as_deref())?;
    let h = open_volume(drive)?;
    let j = journal(h)?; // read the cursor BEFORE scanning so no change is missed
    let t = Instant::now();
    // A saved snapshot is only a head start: the journal replays everything that changed since it was written.
    let init_priority = budget::background();
    let (idx, usn, how) = match load_saved(drive, &j) {
        Some((idx, usn)) => (idx, usn, "loaded"),
        None => (scan(h)?, j.NextUsn, "scanned"),
    };
    unsafe { CloseHandle(h) };
    drop(init_priority);
    eprintln!("{how} {} entries in {:?}, serving {}", idx.len(), t.elapsed(), pipe_name(drive));
    let idx = Arc::new(Mutex::new(Shared { idx, jid: j.UsnJournalID, usn, dirty: how == "scanned" }));

    let sh = idx.clone();
    thread::spawn(move || maintain(drive, sh));
    let sh = idx.clone();
    thread::spawn(move || {
        use winrust_common::resources;
        resources::worker(true);
        // Keep USN replay and foreground queries live. Defer only optional disk snapshots.
        thread::sleep(Duration::from_secs(15));
        loop {
            if resources::level() >= resources::CRITICAL || resources::hot() {
                thread::sleep(Duration::from_secs(30));
                continue;
            }
            save(drive, &sh);
            thread::sleep(SAVE_EVERY);
        }
    });

    let name: Vec<u16> = pipe_name(drive).encode_utf16().chain([0]).collect();
    // the index names every file on the drive, other users' too: it is answered on this PC only, never over the network
    let pipe = unsafe {
        CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 1 << 16, 1 << 16, 0, sa.as_ref().map_or(ptr::null(), |s| s as *const _))
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(format!("cannot create pipe (error {}); is a server already running?", unsafe { GetLastError() }));
    }
    loop {
        let ok = unsafe { ConnectNamedPipe(pipe, ptr::null_mut()) };
        if ok != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED {
            // ManuallyDrop: the pipe handle is reused for the next client, so File must not close it
            let mut f = ManuallyDrop::new(unsafe { File::from_raw_handle(pipe as _) });
            let mut buf = [0u8; REQUEST_MAX];
            if let Ok(n) = f.read(&mut buf) {
                // the typed text, then the client's exclusions, one per line (common/src/search.rs, request)
                let req = String::from_utf8_lossy(&buf[..n]);
                let (q, rest) = req.split_once('\n').unwrap_or((&req, ""));
                let terms = split_terms(q);
                let rules: Vec<Exclude> = parse_excludes(rest).into_iter().filter(|r| r.drive.is_none_or(|d| d == drive)).collect();
                if !terms.is_empty() {
                    let out = render(&idx.lock().unwrap().idx, drive, &terms, &rules);
                    let _ = f.write_all(out.as_bytes());
                    let _ = f.sync_all(); // FlushFileBuffers: wait until the client has read the reply
                }
            }
        }
        unsafe { DisconnectNamedPipe(pipe) };
    }
}

/// rs --bench <term>: scan once, then time the query 5 times (separates query cost from pipe/process overhead).
fn bench(drive: char, args: &[String]) -> Result<(), String> {
    let terms = split_terms(&args.join(" "));
    if terms.is_empty() {
        return Err("usage: rs --bench <term>".into());
    }
    let idx = scan(open_volume(drive)?)?;
    for _ in 0..5 {
        let t = Instant::now();
        let (_, total) = query(&idx, drive, &terms, &[]);
        println!("query {:?} -> {total} hits in {:?}", terms, t.elapsed());
    }
    Ok(())
}

const TASK: &str = "rs-search";

fn ps(script: &str) -> Result<String, String> {
    let o = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .map_err(|e| format!("cannot run powershell: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).into_owned())
    }
}

fn install_dir() -> std::path::PathBuf {
    std::path::Path::new(&env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into())).join("rs-search")
}

/// Registers and starts one boot task per drive. A drive whose task was disabled (Task Scheduler, `Disable-ScheduledTask`)
/// stays disabled and is not started: reinstalling or updating must not bring back a drive the user turned off.
fn task_script(drives: &[char], exe: &str, sid: &str) -> String {
    let list = drives.iter().map(|d| format!("'{d}'")).collect::<Vec<_>>().join(",");
    format!(
        "$off = @(Get-ScheduledTask -TaskName '{TASK}-*' -ErrorAction SilentlyContinue | Where-Object State -eq 'Disabled' | ForEach-Object TaskName); \
         Unregister-ScheduledTask -TaskName {TASK} -Confirm:$false -ErrorAction SilentlyContinue; \
         $t = New-ScheduledTaskTrigger -AtStartup; \
         $s = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -Priority 4 -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1); \
         foreach ($d in {list}) {{ \
           $n = \"{TASK}-$d\"; \
           $a = New-ScheduledTaskAction -Execute '{exe}' -Argument \"-d $d --serve --allow {sid}\"; \
           Register-ScheduledTask -TaskName $n -Action $a -Trigger $t -Settings $s -User SYSTEM -RunLevel Highest -Force | Out-Null; \
           if ($off -contains $n) {{ Disable-ScheduledTask -TaskName $n | Out-Null; \"off $d\" }} else {{ Start-ScheduledTask -TaskName $n }} \
         }}"
    )
}

/// Runs `rs --serve` for every fixed NTFS drive at boot, as SYSTEM, from Program Files (admin-only writable:
/// a SYSTEM task must never run a binary from a user-writable folder). The installing user gets the pipes.
fn install() -> Result<(), String> {
    // the installer passes the signed-in user's SID when UAC was answered with another administrator
    let (sid, who) = match env::var(winrust_common::reg::SID_ENV).ok().filter(|s| winrust_common::reg::valid_sid(s)) {
        Some(sid) => (sid, String::new()),
        None => {
            let who = ps("whoami /user /fo csv /nh")?;
            (who.trim().rsplit('"').nth(1).unwrap_or("").to_string(), who) // "DOM\user","S-1-5-..."
        }
    };
    if !winrust_common::reg::valid_sid(&sid) {
        return Err(format!("cannot determine your SID from: {who}"));
    }
    let drives = fixed_ntfs_drives();
    if drives.is_empty() {
        return Err("no fixed NTFS drives found".into());
    }
    let _ = ps(&format!("Get-ScheduledTask -TaskName '{TASK}*' -ErrorAction SilentlyContinue | Stop-ScheduledTask; Start-Sleep 1"));
    let dir = install_dir();
    let dst = dir.join("rs.exe");
    let me = env::current_exe().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e} (run as admin)", dir.display()))?;
    if me.canonicalize().ok() != dst.canonicalize().ok() {
        std::fs::copy(&me, &dst).map_err(|e| format!("copy to {}: {e}", dst.display()))?;
    }
    let off: Vec<String> = ps(&task_script(&drives, &dst.display().to_string(), &sid))?.lines().filter_map(|l| l.trim().strip_prefix("off ")).map(|d| format!("{d}:")).collect();
    let names: Vec<String> = drives.iter().map(|d| format!("{d}:")).filter(|d| !off.contains(d)).collect();
    println!("installed to {} for {} and started; runs at every boot. Query with: rs <term>", dst.display(), names.join(" "));
    if !off.is_empty() {
        println!("kept disabled: {}", off.join(" "));
    }
    Ok(())
}

fn uninstall() -> Result<(), String> {
    ps(&format!("Get-ScheduledTask -TaskName '{TASK}*' -ErrorAction SilentlyContinue | ForEach-Object {{ Stop-ScheduledTask -InputObject $_; Unregister-ScheduledTask -InputObject $_ -Confirm:$false }}; Start-Sleep 1"))?;
    let _ = std::fs::remove_dir_all(install_dir());
    // the service's saved indexes live in SYSTEM's profile
    let _ = std::fs::remove_dir_all(PathBuf::from(env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())).join(r"System32\config\systemprofile\AppData\Local\rs-search"));
    println!("uninstalled");
    Ok(())
}

fn split_terms(s: &str) -> Vec<String> {
    s.split_whitespace().map(|t| t.to_lowercase()).collect()
}

/// The boot task has no console, so stderr would go nowhere: when run from Program Files, send it to serve-<drive>.log there
/// (admin-only writable, unlike ProgramData where a user could plant a link for SYSTEM to follow). Restarted at 1 MB.
fn serve_log(drive: char) {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
    if !env::current_exe().is_ok_and(|e| e.starts_with(install_dir())) {
        return;
    }
    let p = install_dir().join(format!("serve-{drive}.log"));
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::remove_file(&p);
    }
    let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) else { return };
    unsafe { SetStdHandle(STD_ERROR_HANDLE, f.into_raw_handle() as _) };
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    eprintln!("[{t}] serve {drive}: start"); // unix seconds, like the launcher's install.log
}

fn main() {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let (mut drive, mut explicit) = ('C', None);
    if args.first().map(|a| a == "-d").unwrap_or(false) && args.len() >= 2 {
        drive = args[1].chars().next().unwrap_or('C').to_ascii_uppercase();
        explicit = Some(drive);
        args.drain(..2);
    }
    let cmd = args.first().map(String::as_str);
    if cmd == Some("--serve") {
        serve_log(drive);
    }
    if matches!(cmd, Some("--serve" | "--install" | "--uninstall" | "--bench")) {
        let allow = args.iter().position(|a| a == "--allow").and_then(|i| args.get(i + 1)).cloned();
        let r = match cmd {
            Some("--serve") => serve(drive, allow),
            Some("--install") => install(),
            Some("--bench") => bench(drive, &args[1..]),
            _ => uninstall(),
        };
        if let Err(e) = r {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let q = args.join(" ");
    let terms = split_terms(&q);
    if terms.is_empty() {
        eprintln!("usage: rs [-d X] <term>...   |   rs [-d X] --serve");
        std::process::exit(2);
    }

    // Ask every drive's service; a missing pipe only means that drive has none (or the user excluded the whole drive).
    let rules = excludes();
    let mut answered = false;
    for d in explicit.map_or_else(drive_letters, |d| vec![d]) {
        match ask_excluding(d, &q, &rules) {
            Some(Ok(out)) => {
                answered = true;
                print!("{out}");
            }
            Some(Err(e)) => {
                eprintln!("cannot reach the {d}: service: {e}");
                std::process::exit(1);
            }
            None => {}
        }
    }
    if answered {
        return;
    }
    // No service anywhere: scan the volume(s) ourselves (needs an admin shell).
    for d in explicit.map_or_else(fixed_ntfs_drives, |d| vec![d]).into_iter().filter(|&d| !rules.iter().any(|r| r.hides_drive(d))) {
        let t = Instant::now();
        let idx = open_volume(d).and_then(scan).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1);
        });
        eprintln!("no server running; indexed {} entries on {d}: in {:?}", idx.len(), t.elapsed());
        let rules: Vec<Exclude> = rules.iter().filter(|r| r.drive.is_none_or(|x| x == d)).cloned().collect();
        print!("{}", render(&idx, d, &terms, &rules));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Index {
        let mut idx = Index::new();
        idx.insert(5, 0, "Users"); // parent 0 is not in the index = volume root
        idx.insert(6, 5, "Docs");
        idx.insert(7, 6, "Report Final.TXT");
        idx.insert(8, 6, "report");
        idx.insert(10, 0, "WinSxS");
        idx.insert(11, 10, "hosts");
        idx.insert(12, 6, "hosts"); // longer path than the WinSxS one, but must still win
        idx
    }

    #[test]
    fn frn_sequence_bits_are_ignored_and_delete_rename_work() {
        let mut idx = sample();
        idx.insert((3 << 48) | 13, (9 << 48) | 6, "new.txt"); // real FRNs carry a sequence number up top
        assert_eq!(full_path(&idx, 'C', 13), "C:\\Users\\Docs\\new.txt");
        idx.insert(13, 6, "renamed.txt");
        idx.remove((3 << 48) | 7);
        assert_eq!(full_path(&idx, 'C', 13), "C:\\Users\\Docs\\renamed.txt");
        assert_eq!(query(&idx, 'C', &["report".into()], &[]).1, 1); // "Report Final.TXT" is gone
        assert_eq!(idx.len(), 7);
    }

    fn snapshot(idx: &Index) -> Vec<u8> {
        let mut b = Vec::new();
        idx.write_to(&mut b, 42, 1000).unwrap();
        b
    }

    #[test]
    fn snapshot_roundtrips_including_garbage_and_deletes() {
        let mut idx = sample();
        idx.insert(13, 6, "old name");
        idx.insert(13, 6, "new name"); // leaves garbage in the arena
        idx.remove(7);
        let (back, jid, usn) = Index::read_from(&snapshot(&idx)).unwrap();
        assert_eq!((jid, usn, back.len(), back.garbage), (42, 1000, idx.len(), idx.garbage));
        assert_eq!(full_path(&back, 'C', 13), "C:\\Users\\Docs\\new name");
        assert_eq!(query(&back, 'C', &["report".into()], &[]).1, 1); // record 7 stays deleted
    }

    #[test]
    fn masks_survive_edits_compaction_and_legacy_snapshots() {
        let mut idx = sample();
        idx.insert(65540, 6, "OldFile.txt"); // crosses the first allocation
        idx.insert(65540, 6, "NotePad.EXE");
        idx.insert(65541, 6, "notepad.exe");
        idx.remove(65541);
        idx.insert(16, 6, "รายงานไทย.ÜBER");
        idx.insert(17, 6, "Kelvin.LOG");
        idx.insert(18, 6, "İstanbul.ABC");
        idx.compact();
        let (loaded, _, _) = Index::read_from(&snapshot(&idx)).unwrap();
        for index in [&idx, &loaded] {
            for (q, hits) in [("OldFile", 0), ("NOtePad.exe", 1), ("note eXe", 1),
                              ("ไทย üb", 1), ("kelvin", 1), ("i\u{307}stanbul", 1), ("x", 3)] {
                let terms = split_terms(q);
                for workers in [1, 2, 4] {
                    assert_eq!(query_with_limit(index, 'C', &terms, workers, &[]).1, hits, "{q}");
                }
            }
            for (i, e) in index.ents.iter().enumerate() {
                if e.meta == 0 {
                    assert_eq!(index.bigrams[i], 0);
                } else {
                    assert_eq!(index.bigrams[i], bigram_mask(index.name(e)));
                }
            }
        }
    }

    #[test]
    fn every_substring_passes_the_filter_but_collisions_still_require_a_match() {
        let mut idx = Index::new();
        for (i, name) in ["REPORT-2026.txt", "notepad.ExE", "ไทยÜ.İ", "ΣΟΣ", "Kelvin"].iter().enumerate() {
            idx.insert(i as u64 + 1, 0, name);
            let folded = name.to_lowercase();
            for (start, _) in folded.char_indices() {
                for (end, _) in folded.char_indices().filter(|&(end, _)| end > start)
                    .chain(std::iter::once((folded.len(), ' '))) {
                    let bits = bigram_mask(&folded[start..end]);
                    assert_eq!(idx.bigrams[i + 1] & bits, bits);
                }
            }
        }
        idx.bigrams.fill(u32::MAX);
        assert_eq!(query(&idx, 'C', &split_terms("unrelated"), &[]).1, 0);
    }

    #[test]
    fn packed_slots_preserve_boundaries_reuse_and_snapshot_format() {
        let mut idx = Index::new();
        let long = "ไทย".repeat(30);
        idx.insert(1, 0x00ff_ffff, &"a".repeat(239));
        assert!(idx.metadata.wide.is_empty());
        idx.insert(2, 0, &"b".repeat(240));
        idx.insert(3, 0x0100_0000, "short");
        idx.insert(4, u32::MAX as u64, &long);
        assert_eq!(idx.metadata.wide.len(), 3);
        idx.remove(2);
        idx.insert(3, 5, "small");
        idx.insert(2, 1, &"z".repeat(u16::MAX as usize));
        idx.insert(5, 1, &long);
        assert_eq!(idx.metadata.wide.len(), 3);
        idx.compact();
        let bytes = snapshot(&idx);
        let (back, _, _) = Index::read_from(&bytes).unwrap();
        assert_eq!(bytes, snapshot(&back));
        for index in [&idx, &back] {
            assert_eq!(index.get(1), Some((0x00ff_ffff, "a".repeat(239).as_str())));
            assert_eq!(index.get(2), Some((1, "z".repeat(u16::MAX as usize).as_str())));
            assert_eq!(index.get(3), Some((5, "small")));
            assert_eq!(index.get(4), Some((u32::MAX, long.as_str())));
            assert_eq!(index.get(5), Some((1, long.as_str())));
        }
    }

    #[test]
    fn unicode_shard_boundaries_renames_and_removals_match_full_scan() {
        let mut idx = Index::new();
        for i in 0..=257 {
            idx.insert(i, 0, if i % 3 == 0 { "ไทย.TXT" } else { "file.txt" });
        }
        for i in [1, 63, 64, 65, 127, 128, 129, 192, 193, 255, 256, 257] {
            idx.insert(i, 0, "ใหม่ไทย.TXT");
        }
        idx.insert(0, 0, "now-ascii.txt");
        idx.remove(64);
        idx.insert(128, 0, "Ελληνικά");
        idx.compact();
        let (back, _, _) = Index::read_from(&snapshot(&idx)).unwrap();
        for index in [&idx, &back] {
            for rec in 0..index.ents.len() {
                let marked = index.non_ascii[rec / 64] & (1 << (rec % 64)) != 0;
                assert_eq!(marked, index.get(rec as u32).is_some_and(|(_, s)| !s.is_ascii()));
            }
            for q in ["ไ", "ไทย", "txt ไทย", "ελλ", "ไม่มี"] {
                let terms = split_terms(q);
                let expected: Vec<_> = (0..258).filter(|&rec| {
                    index.get(rec).is_some_and(|(_, name)| terms.iter().all(|t| name.to_lowercase().contains(t)))
                }).collect();
                for workers in [1, 2, 3, 4, 7] {
                    let best = candidates::scan(index, &terms, workers, |_| true);
                    let mut found: Vec<_> = best.hits.iter().map(|hit| hit.3).collect();
                    found.sort_unstable();
                    assert_eq!(found, expected);
                    assert_eq!(best.total, expected.len());
                }
            }
        }
    }

    #[test]
    fn corrupt_snapshots_are_rejected_not_trusted() {
        let good = snapshot(&sample());
        assert!(Index::read_from(&good).is_some());
        assert!(Index::read_from(&good[..good.len() - 1]).is_none(), "truncated");
        assert!(Index::read_from(&[good.clone(), vec![0]].concat()).is_none(), "trailing bytes");
        let mut bad_magic = good.clone();
        bad_magic[0] ^= 0xff;
        assert!(Index::read_from(&bad_magic).is_none(), "magic");
        let mut bad_utf8 = good.clone();
        *bad_utf8.last_mut().unwrap() = 0xff; // last byte of the arena: not valid UTF-8 (read back unchecked otherwise)
        assert!(Index::read_from(&bad_utf8).is_none(), "utf-8");
        let mut bad_count = good.clone();
        bad_count[8 + 4 * 8] ^= 1; // the `live` counter no longer matches the slots
        assert!(Index::read_from(&bad_count).is_none(), "live count");
        assert!(Index::read_from(&[]).is_none());
    }

    #[test]
    fn start_menu_shortcuts_come_first() {
        let mut idx = sample();
        idx.insert(30, 0, "ProgramData");
        idx.insert(31, 30, "Start Menu");
        idx.insert(32, 31, "Programs");
        idx.insert(33, 32, "My Editor.lnk");
        idx.insert(34, 6, "editor"); // exact name match, but not an app shortcut
        idx.insert(35, 6, "My Editor.lnk"); // .lnk outside the Start Menu (e.g. Recent): second tier, after the apps
        let (p, _) = query(&idx, 'C', &["editor".into()], &[]);
        assert_eq!(p[0], "C:\\ProgramData\\Start Menu\\Programs\\My Editor.lnk");
        assert!(p[1].ends_with("My Editor.lnk") && !p[1].contains("Start Menu"), "other shortcuts come right after the apps");
        assert_eq!(p[2], "C:\\Users\\Docs\\editor");
    }

    #[test]
    fn contains_ci_handles_ascii_and_unicode() {
        assert!(contains_ci("Report Final.TXT", "final"));
        assert!(!contains_ci("abc", "abcd"));
        assert!(contains_ci("ÄPFEL.txt", "äpfel")); // non-ASCII falls back to to_lowercase
        assert!(contains_ci("anything", ""));
    }

    // cargo test --release -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_query_over_1_5m_names() {
        let mut idx = Index::new();
        for i in 1..1_500_000u64 {
            idx.insert(i, 5, &format!("Some_File_Name_{i}.dat"));
        }
        let t = std::time::Instant::now();
        let (_, total) = query(&idx, 'C', &["name_77".into()], &[]);
        eprintln!("query over {} names: {:?}, {total} hits", idx.len(), t.elapsed());
    }

    // cargo test --release bench_exclusions -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_exclusions_over_1_5m_names_six_folders_deep() {
        let mut idx = Index::new();
        for (i, n) in ["Users", "Alice", "src", "app", "node_modules", "pkg"].iter().enumerate() {
            idx.insert(10 + i as u64, if i == 0 { 0 } else { 9 + i as u64 }, n);
        }
        for i in 100..1_500_000u64 {
            idx.insert(i, 15, &format!("Some_File_Name_{i}.dat"));
        }
        // none of them matches: the worst case, every hit is walked up to the root and kept
        let rules = parse_excludes("C:\\Temp\nbuild\n.git\nAppData\\Local\\Temp");
        for terms in [["name_77".to_string()], ["file".to_string()]] {
            let t = Instant::now();
            let (_, all) = query(&idx, 'C', &terms, &[]);
            let plain = t.elapsed();
            let t = Instant::now();
            let (_, left) = query(&idx, 'C', &terms, &rules);
            eprintln!("{terms:?}: {all} hits in {plain:?}; with 4 exclusions {left} hits in {:?}", t.elapsed());
        }
    }

    #[test]
    #[ignore]
    fn bench_snapshot_of_1_5m_names() {
        let mut idx = Index::new();
        for i in 1..1_500_000u64 {
            idx.insert(i, 5, &format!("Some_File_Name_{i}.dat"));
        }
        let (t, b) = (Instant::now(), snapshot(&idx));
        let w = t.elapsed();
        let t = Instant::now();
        assert!(Index::read_from(&b).is_some());
        eprintln!("snapshot {} MB: write {w:?}, load+validate {:?}", b.len() >> 20, t.elapsed());
    }

    #[test]
    fn compaction_keeps_live_names() {
        let mut idx = sample();
        let big = "x".repeat(1000);
        for _ in 0..9000 {
            idx.insert(20, 6, &big); // each rewrite orphans 1000 bytes -> triggers compact() past 8 MB
        }
        assert!(idx.arena.len() < 4 << 20, "arena was not compacted: {}", idx.arena.len());
        assert_eq!(idx.get(20).unwrap().1, big);
        assert_eq!(full_path(&idx, 'C', 12), "C:\\Users\\Docs\\hosts");
    }

    #[test]
    fn os_component_stores_rank_last_within_a_tie() {
        let (p, total) = query(&sample(), 'C', &["hosts".into()], &[]);
        assert_eq!(total, 2);
        assert_eq!(p, vec!["C:\\Users\\Docs\\hosts", "C:\\WinSxS\\hosts"]);
    }

    #[test]
    fn exe_files_rank_first() {
        let mut idx = sample();
        idx.insert(20, 6, "tool.txt");
        idx.insert(21, 0, "tooling.exe"); // longer name and path than tool.txt, must still be first
        let (p, _) = query(&idx, 'C', &["tool".into()], &[]);
        assert_eq!(p[0], "C:\\tooling.exe");
    }

    #[test]
    fn resolves_paths() {
        assert_eq!(full_path(&sample(), 'C', 7), "C:\\Users\\Docs\\Report Final.TXT");
    }

    #[test]
    fn ranks_exact_then_prefix_and_requires_all_terms() {
        let idx = sample();
        let (p, total) = query(&idx, 'C', &["report".into()], &[]);
        assert_eq!(total, 2);
        assert_eq!(p[0], "C:\\Users\\Docs\\report");
        assert_eq!(p[1], "C:\\Users\\Docs\\Report Final.TXT");
        assert_eq!(query(&idx, 'C', &["report".into(), "txt".into()], &[]).1, 1);
        assert_eq!(query(&idx, 'C', &["nope".into()], &[]).1, 0);
    }

    #[test]
    fn rebuild_backoff_grows_and_resets_after_stable_run() {
        let b = next_backoff(15, Duration::from_secs(2));
        assert_eq!(b, 30);
        let b = next_backoff(b, Duration::from_secs(5));
        assert_eq!(b, 60);
        let b = next_backoff(b, Duration::from_secs(5));
        assert_eq!(b, 120);
        let b = next_backoff(b, Duration::from_secs(5));
        assert_eq!(b, 120);
        assert_eq!(next_backoff(b, Duration::from_secs(60)), 15);
    }

    #[test]
    fn excluded_folders_are_not_hits_and_cannot_crowd_out_the_rest() {
        let mut idx = sample();
        idx.insert(40, 0, "Tmp");
        for i in 0..150u64 {
            idx.insert(100 + i, 40, &format!("r{i}.json")); // C:\Tmp\r0.json: shorter than any real hit, so it fills the rows
        }
        idx.insert(41, 6, "real.json");
        let json = [".json".to_string()];
        let (p, total) = query(&idx, 'C', &json, &[]);
        assert_eq!((total, p.len()), (151, SHOW));
        assert!(!p.iter().any(|p| p.ends_with("real.json")), "without exclusions the folder takes every row");

        let (p, total) = query(&idx, 'C', &json, &parse_excludes(r"C:\Tmp"));
        assert_eq!((total, p), (1, vec![r"C:\Users\Docs\real.json".to_string()]));
        assert_eq!(query(&idx, 'C', &["tmp".into()], &parse_excludes(r"c:\tmp")).1, 0, "the folder itself");
        assert_eq!(query(&idx, 'C', &json, &parse_excludes(r"D:\Tmp")).1, 151, "another drive's folder");
        assert_eq!(query(&idx, 'C', &json, &parse_excludes("tmp")).1, 1, "a name without a drive: anywhere");
        assert_eq!(query(&idx, 'C', &["report".into()], &parse_excludes(r"Users\Docs")).1, 0);
        assert!(excluded(&idx, 'C', 7, &parse_excludes("docs")) && !excluded(&idx, 'C', 11, &parse_excludes("docs")));
    }

    #[test]
    fn reinstall_keeps_disabled_drive_tasks_off() {
        let s = task_script(&['C', 'W'], r"C:\Program Files\rs-search\rs.exe", "S-1-5-21-1-2-3-1001");
        let (off, reg) = (s.find("$off = ").unwrap(), s.find("Register-ScheduledTask").unwrap());
        assert!(off < reg, "the disabled tasks are read before they are replaced");
        assert!(s[..reg].contains("Where-Object State -eq 'Disabled'"));
        assert!(s.contains("foreach ($d in 'C','W')"));
        assert!(s[reg..].contains("if ($off -contains $n) { Disable-ScheduledTask -TaskName $n"), "{s}");
        assert!(s.contains(r#"-Execute 'C:\Program Files\rs-search\rs.exe' -Argument "-d $d --serve --allow S-1-5-21-1-2-3-1001""#), "{s}");
    }
}
