//! Data for the desktop. Disk and search-service calls run off the UI thread.
use super::*;
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::sync::atomic::{AtomicUsize, Ordering};

const LIMIT: usize = 64;
const PREVIEW: u64 = 16 * 1024;
pub(super) static VERSION: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Action {
    File(PathBuf),
    Terminal,
    Code,
    Folder,
    Desktop,
}
#[derive(Clone)]
pub(super) struct Row {
    pub directory: bool,
    pub label: String,
    pub detail: String,
    pub action: Action,
}
impl Row {
    fn file(path: PathBuf) -> Self {
        let detail = path.parent().unwrap_or(&path).to_string_lossy().into_owned();
        Self { directory: path.is_dir(), label: basename(&path), detail, action: Action::File(path) }
    }
}
pub(super) fn basename(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

pub(super) fn config() -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("WinRust"))
}

fn local(p: &Path) -> bool {
    matches!(p.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_))) && p.is_absolute()
        && !p.components().any(|c| c == std::path::Component::ParentDir)
        && !p.to_string_lossy()[2..].contains(':')
}

fn bounded(path: &Path, cap: u64) -> Option<Vec<u8>> {
    if !local(path) { return None; }
    let meta = fs::symlink_metadata(path).ok()?;
    // Avoid hydrating cloud placeholders or following reparse points for a preview.
    if !meta.is_file() || meta.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0 {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(cap).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

pub(super) fn project() -> PathBuf {
    let saved = config().and_then(|p| bounded(&p.join("last-project.txt"),4096))
        .and_then(|s| String::from_utf8(s).ok()).map(|s| PathBuf::from(s.trim()));
    let home = PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default());
    [env::var_os("WINRUST_ECO_PROJECT").map(PathBuf::from), saved, Some(home.join("Documents"))]
        .into_iter().flatten().find(|p| local(p) && p.is_dir()).unwrap_or(home)
}

pub(super) fn remember(dir: &Path) {
    if let Some(root) = config() && local(dir) && let Some(s) = dir.to_str()
        && env::var_os("WINRUST_ECO_PROJECT").is_none() && fs::create_dir_all(&root).is_ok() {
        let _ = fs::write(root.join("last-project.txt"),s);
    }
}

pub(super) fn branch(root: &Path) -> String {
    let Some(head) = bounded(&root.join(".git/HEAD"),512) else { return String::new() };
    let text = String::from_utf8_lossy(&head);
    let text = text.trim();
    text.strip_prefix("ref: refs/heads/").unwrap_or(text).chars().take(42).collect()
}

pub(super) fn home(root: &Path) -> Vec<Row> {
    let row = |label: &str, action| Row { directory: false, label: label.into(), detail: root.to_string_lossy().into_owned(), action };
    let mut list = vec![
        row(&basename(root), Action::Folder),
        row(t!("Терминал", "Open terminal"), Action::Terminal),
    ];
    if menus::code().is_some() {
        list.push(row(t!("Открыть в VS Code", "Open in VS Code"), Action::Code));
    }
    list.push(Row { directory: false, label: t!("Рабочий стол", "Desktop files").into(),
        detail: t!("Папка рабочего стола", "Open your original Desktop folder").into(), action: Action::Desktop });
    list
}

fn matches(name: &str, terms: &[&str]) -> bool {
    let name = name.to_lowercase();
    terms.iter().all(|t| name.contains(t))
}

pub(super) fn find(root: &Path, query: &str, version: usize, partial: impl FnOnce(Vec<Row>)) -> Vec<Row> {
    let key = query.trim().to_lowercase();
    if key.is_empty() { return home(root); }
    let terms: Vec<_> = key.split_whitespace().collect();
    let mut rows = home(root);
    rows.retain(|r| matches(&r.label, &terms));
    let typed = PathBuf::from(query.trim().trim_matches('"'));
    if local(&typed) && typed.exists() { return vec![Row::file(typed)]; }
    let rules = winrust_common::search::excludes();
    // Keep a bounded local fallback for a stopped or still indexing service.
    let mut dirs = std::collections::VecDeque::from([root.to_owned()]);
    let mut budget = 640;
    let mut remaining_dirs = 32;
    let mut found = Vec::new();
    let current = || VERSION.load(Ordering::Relaxed) == version;
    while let Some(dir) = dirs.pop_front() {
        if !current() || budget == 0 || remaining_dirs == 0 { break; }
        remaining_dirs -= 1;
        let Ok(children) = fs::read_dir(dir) else { continue };
        for f in children.flatten().take(budget) {
            budget -= 1;
            let path = f.path();
            let name = basename(&path);
            if name.starts_with('.') || matches!(name.as_str(), "target" | "node_modules" | "vendor")
                || winrust_common::search::hidden(&rules, &path.to_string_lossy()) { continue; }
            if matches(&name, &terms) { found.push(path.clone()); }
            if dirs.len() < 32 && f.metadata().is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0) {
                dirs.push_back(path);
            }
        }
    }
    found.sort_by_cached_key(|p| {
        let name = basename(p).to_lowercase();
        (name != key, !name.starts_with(&key), p.extension().is_none(), name.len(), name)
    });
    rows.extend(found.iter().take(LIMIT).cloned().map(Row::file));
    rows.truncate(LIMIT);
    if current() && rows.len() < LIMIT {
        if !rows.is_empty() { partial(rows.clone()); }
        for path in winrust_common::search::ask_all(query.trim()) {
            if !current() || rows.len() >= LIMIT { break; }
            let p = PathBuf::from(path);
            if local(&p) && !found.contains(&p) {
                // Remote or offline search hits must never block for metadata.
                let detail = p.parent().unwrap_or(&p).to_string_lossy().into_owned();
                rows.push(Row { label: basename(&p), detail, directory: false, action: Action::File(p) });
            }
        }
    }
    rows
}

pub(super) fn preview(path: &Path) -> Vec<String> {
    let fallback = || vec![t!("Нет предпросмотра", "Preview unavailable").to_owned()];
    if path.is_dir() { return vec![t!("Папка", "Folder").to_owned(), path.display().to_string()]; }
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    if !matches!(ext.as_str(), "rs" | "txt" | "md" | "csv" | "json" | "toml" | "js" | "ts" | "py" |
        "css" | "html" | "go" | "log" | "xml" | "yml" | "yaml" | "ini" | "ps1" | "tsx" | "jsx") {
        return fallback();
    }
    let Some(bytes) = bounded(path,PREVIEW) else { return fallback() };
    if bytes.contains(&0) { return fallback(); }
    String::from_utf8_lossy(&bytes).lines().take(40)
        .map(|line| line.chars().take(200).collect::<String>().replace('\t',"    ")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn path_and_terms() {
        assert!(local(Path::new(r"C:\dev\repo")));
        for p in [r"\\server\share\a", r"\\.\pipe\foo", "shell:startup", r"C:\foo.txt:bar", r"C:\..\x"] {
            assert!(!local(Path::new(p)));
        }
        assert!(matches("BenchMark.MD", &["bench", "md"]));
        assert!(matches("\u{e44}\u{e17}\u{e22}.txt", &["\u{e44}\u{e17}\u{e22}"]));
    }
    #[test]
    fn bounded_preview() {
        let dir = env::temp_dir().join(format!("eco-test-{}-{}",std::process::id(),VERSION.load(Ordering::Relaxed)));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("demo.md");
        fs::write(&file, "x".repeat(30000)).unwrap();
        assert_eq!(bounded(&file,PREVIEW).unwrap().len(),PREVIEW as usize);
        assert_eq!(preview(&file)[0].len(),200);
        fs::write(&file,b"secret\0").unwrap();
        assert!(!preview(&file)[0].contains("secret"));
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
