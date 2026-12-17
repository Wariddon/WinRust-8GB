//! The service publishes snapshots by replacement, never by editing a live view.
use super::*;
use std::{os::windows::{fs::OpenOptionsExt, io::AsRawHandle}, path::Path};
use windows_sys::Win32::System::Memory::*;

struct View {
    _file: File,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
    offset: usize,
}

// SAFETY: this is an owned, read-only view, with a non-write-sharing file
// handle held for the entire lifetime. No thread can mutate through this type.
unsafe impl Send for View {}
unsafe impl Sync for View {}

impl Drop for View {
    fn drop(&mut self) {
        unsafe { UnmapViewOfFile(self.view); }
    }
}

impl AsRef<[u8]> for View {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: open checks the length and maps the entire file. Drop unmaps it.
        let all = unsafe { std::slice::from_raw_parts(self.view.Value.cast::<u8>(), self.len) };
        &all[self.offset..]
    }
}

impl View {
    fn retain_names(&mut self) {
        // Slots have already been decoded. Keep only the allocation-aligned
        // range containing names, so pages for those slots can be reclaimed.
        use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
        unsafe {
            let mut info = SYSTEM_INFO::default();
            GetSystemInfo(&mut info);
            let unit = info.dwAllocationGranularity as usize;
            if unit == 0 || self.offset < unit || self.offset == self.len {
                return;
            }
            let start = self.offset / unit * unit;
            let map = CreateFileMappingW(self._file.as_raw_handle(), ptr::null(), PAGE_READONLY, 0, 0, ptr::null());
            if map.is_null() { return; }
            let names = MapViewOfFile(map, FILE_MAP_READ, (start >> 32) as u32, start as u32, self.len - start);
            CloseHandle(map);
            if names.Value.is_null() { return; }
            UnmapViewOfFile(self.view);
            self.view = names;
            self.offset -= start;
            self.len -= start;
        }
    }

    fn open(path: &Path) -> Option<Self> {
        let file = File::options().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).open(path).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        if !(48..=isize::MAX as usize).contains(&len) {
            return None;
        }
        unsafe {
            let map = CreateFileMappingW(file.as_raw_handle(), ptr::null(), PAGE_READONLY, 0, 0, ptr::null());
            if map.is_null() {
                return None;
            }
            let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, len);
            CloseHandle(map);
            if view.Value.is_null() {
                return None;
            }
            Some(Self { _file: file, view, len, offset: 0 })
        }
    }
}

pub(super) fn load(path: &Path) -> Option<(Index, u64, i64)> {
    let Some(mut view) = View::open(path) else {
        return Index::read_from(&fs::read(path).ok()?);
    };
    let (mut idx, jid, usn, names) = Index::decode(view.as_ref())?;
    idx.split = names.len();
    view.offset = view.len - idx.split;
    view.retain_names();
    idx.prefix = Some(Box::new(view));
    Some((idx, jid, usn))
}

// Windows 10+ NTFS can replace an open file without making a heap copy.
// Keep one old snapshot alive until compaction or shutdown.
fn replace_open(tmp: &Path, path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let name: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().collect();
    let file = File::options().access_mode(DELETE).open(tmp)?;
    let bytes = size_of_val(name.as_slice());
    let size = size_of::<FILE_RENAME_INFO>() + bytes;
    let mut buf = vec![0usize; size.div_ceil(size_of::<usize>())];
    // SAFETY: usize storage provides pointer alignment and includes room for
    // the variable-length UTF-16 name. The Win32 call consumes it synchronously.
    unsafe {
        let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        (*info).Anonymous.Flags = 1 | 2; // REPLACE_IF_EXISTS | POSIX_SEMANTICS
        (*info).FileNameLength = bytes as u32;
        ptr::copy_nonoverlapping(name.as_ptr(), (&raw mut (*info).FileName).cast::<u16>(), name.len());
        if SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfoEx, info.cast(), size as u32) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub(super) fn publish(idx: &mut Index, tmp: &Path, path: &Path) -> io::Result<()> {
    match fs::rename(tmp, path) {
        Err(e) if idx.prefix.is_some() && matches!(e.raw_os_error(), Some(5 | 32 | 1224)) => {
            if replace_open(tmp, path).is_ok() {
                return Ok(());
            }
            // Some filesystems cannot replace an open destination. Detach
            // before retrying. Even if the retry fails the live index is valid.
            idx.compact();
            fs::rename(tmp, path)
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_replace_and_compact() {
        let path = env::temp_dir().join(format!("rs-map-{}-{}.bin", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let tmp = path.with_extension("new");
        let mut src = Index::new();
        src.insert(7, 5, "old");
        src.insert(8, 5, "keep");
        src.insert(9, 5, "remove");
        src.insert(9000, 5, "far");
        src.write_to(&mut File::create_new(&path).unwrap(), 1, 2).unwrap();
        let (mut idx, _, _) = load(&path).unwrap();
        assert!(idx.prefix.is_some() && idx.arena.is_empty());
        assert!(File::options().write(true).open(&path).is_err());
        idx.insert(7, 5, "\u{e44}\u{e17}\u{e22}");
        idx.remove(9);
        idx.insert(10, 8, "new");
        idx.write_to(&mut File::create_new(&tmp).unwrap(), 3, 4).unwrap();
        publish(&mut idx, &tmp, &path).unwrap();
        assert!(idx.prefix.is_some(), "mapped file was copied on save");
        let (mut back, j, u) = load(&path).unwrap();
        assert_eq!((j, u, back.len()), (3, 4, 4));
        for i in [7, 8, 9, 10, 9000] {
            assert_eq!(back.get(i), idx.get(i));
        }
        back.insert(11, 5, "tail");
        back.compact();
        assert_eq!(back.get(8), Some((5, "keep")));
        assert_eq!(back.get(11), Some((5, "tail")));
        drop(idx);
        drop(back);
        let mut raw = fs::read(&path).unwrap();
        *raw.last_mut().unwrap() = 255;
        fs::write(&path, raw).unwrap();
        assert!(load(&path).is_none());
        fs::remove_file(path).unwrap();
    }
}
