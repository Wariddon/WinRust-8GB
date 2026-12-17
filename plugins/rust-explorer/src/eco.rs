//! A bottom-most native desktop. The taskbar and Alt+Space launcher stay independent.
#![allow(unsafe_op_in_unsafe_fn)]
use super::{env, fs, menus, power, ptr, sh, t, Path, PathBuf, RefCell};
use std::sync::{atomic::Ordering, mpsc};
use windows_sys::Win32::{
    Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

mod model;
mod paint;
use model::{Action, Row, VERSION};

static DEMO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(super) fn demo() -> bool { DEMO.load(Ordering::Relaxed) }
const READY: u32 = WM_APP + 207;
const SEARCH: usize = 35;
const REFRESH: u32 = WM_APP + 208;
const ROWS: usize = 5;
fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
enum Job { Find(PathBuf, String), Preview(PathBuf) }
enum Reply { Partial(Vec<Row>), List(Vec<Row>), Content(Vec<String>) }
struct State {
    root: PathBuf,
    branch: String,
    query: String,
    edit: HWND,
    brush: HBRUSH,
    font: HFONT,
    rows: Vec<Row>,
    index: usize,
    top: usize,
    preview: bool,
    busy: bool,
    lines: Vec<String>,
    tx: mpsc::Sender<(usize,Job)>,
    answers: mpsc::Receiver<(usize,Reply)>,
}
thread_local! { static STATE: RefCell<Option<State>> = const { RefCell::new(None) }; }
fn state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with_borrow_mut(|s| f(s.as_mut().expect("desktop initialized")))
}
fn next() -> usize { VERSION.fetch_add(1, Ordering::Relaxed) + 1 }

impl State {
    fn new(h: HWND, edit: HWND) -> Self {
        let root = model::project();
        let (tx, rx) = mpsc::channel::<(usize,Job)>();
        let (out,answers) = mpsc::channel();
        let hwnd = h as isize;
        std::thread::spawn(move || {
            while let Ok((v,job)) = rx.recv() {
                if VERSION.load(Ordering::Relaxed) != v { continue; }
                let result = match job {
                    Job::Find(dir, q) => Reply::List(model::find(&dir,&q,v,|rows| {
                        if out.send((v,Reply::Partial(rows))).is_ok() {
                            unsafe { PostMessageW(hwnd as HWND, READY,0,0); }
                        }
                    })),
                    Job::Preview(p) => Reply::Content(model::preview(&p)),
                };
                if VERSION.load(Ordering::Relaxed) != v { continue; }
                if out.send((v,result)).is_err() { break; }
                unsafe { PostMessageW(hwnd as HWND, READY, 0, 0); }
            }
        });
        Self { branch: model::branch(&root), rows: model::home(&root), root, edit,
            brush: unsafe { CreateSolidBrush(paint::BG) }, font: ptr::null_mut(),
            index: 0, top: 0, query: String::new(), preview: false, busy: false,
            lines: Vec::new(), tx, answers }
    }

    fn select(&mut self, index: usize) {
        self.index = index.min(self.rows.len().saturating_sub(1));
        self.top = self.top.min(self.index).max((self.index + 1).saturating_sub(ROWS));
        self.lines.clear();
        if self.busy { return; }
        let version = next();
        if self.preview && let Some(Row { action: Action::File(path), .. }) = self.rows.get(self.index) {
            let _ = self.tx.send((version,Job::Preview(path.clone())));
        }
    }

    fn receive(&mut self) {
        while let Ok((v,reply)) = self.answers.try_recv() {
            if v != VERSION.load(Ordering::Relaxed) { continue; }
            match reply {
                Reply::Partial(rows) => {
                    self.busy = false;
                    self.rows = rows;
                    if self.preview { self.select(0); }
                }
                Reply::List(rows) => {
                    self.busy = false;
                    self.rows = rows;
                    self.select(0);
                }
                Reply::Content(lines) => self.lines = lines,
            }
        }
    }
}

unsafe fn repaint(h: HWND) { InvalidateRect(h,ptr::null(),0); }

unsafe fn change(h: HWND) {
    let edit = state(|s| s.edit);
    let mut buf = [0u16; 513];
    let n = GetWindowTextW(edit,buf.as_mut_ptr(),buf.len() as i32);
    let q = String::from_utf16_lossy(&buf[..n as usize]);
    KillTimer(h,SEARCH);
    next();
    let search = !q.trim().is_empty();
    state(|s| {
        s.query = q;
        s.busy = search;
        s.rows.clear();
        s.lines.clear();
        s.index = 0;
        s.top = 0;
        if !search {
            s.preview = false;
            s.rows = model::home(&s.root);
        }
    });
    if search { SetTimer(h,SEARCH,winrust_common::search::DEBOUNCE_MS,None); }
    repaint(h);
}

unsafe fn launch(h: HWND, action: Action, parent: bool) {
    let root = state(|s| s.root.clone());
    let path = match action {
        Action::Terminal => {
            if menus::wt().is_some() { menus::open_term(&root); }
            else if let Some(sys) = env::var_os("SystemRoot") {
                let _ = std::process::Command::new(PathBuf::from(sys).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
                    .arg("-NoProfile").current_dir(root).spawn();
            }
            return;
        }
        Action::Code => { menus::open_code(&root); return; }
        Action::Folder => root,
        Action::Desktop => {
            let Some(dir) = sh::desktop_dirs().into_iter().next() else { return };
            dir
        }
        Action::File(p) if parent => p.parent().unwrap_or(&p).to_owned(),
        Action::File(p) => p,
    };
    let is_dir = path.is_dir();
    let dest = wide(&path.to_string_lossy());
    static OLE: std::sync::Once = std::sync::Once::new();
    OLE.call_once(sh::init);
    if ShellExecuteW(h,wide("open").as_ptr(),dest.as_ptr(),ptr::null(),ptr::null(),SW_SHOWNORMAL) as usize > 32 {
        if is_dir && !demo() {
            model::remember(&path);
            state(|s| {
                s.branch = model::branch(&path);
                s.root = path;
            });
        }
        reset(h);
    } else {
        InvalidateRect(h,ptr::null(),0);
    }
}

unsafe fn reset(h: HWND) {
    let edit = state(|s| s.edit);
    if GetWindowTextLengthW(edit) != 0 { SetWindowTextW(edit,wide("").as_ptr()); }
    else { change(h); }
}

unsafe fn key(h: HWND, vk: u16) -> bool {
    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
    match vk {
        VK_DOWN | VK_UP | VK_NEXT | VK_PRIOR => state(|s| {
            let step = if matches!(vk,VK_NEXT | VK_PRIOR) { ROWS } else { 1 };
            let i = if matches!(vk,VK_DOWN | VK_NEXT) { s.index + step } else { s.index.saturating_sub(step) };
            s.select(i);
        }),
        VK_F3 => state(|s| { s.preview = !s.preview; s.select(s.index); }),
        VK_ESCAPE => reset(h),
        VK_RETURN => {
            if let Some(action) = state(|s| s.rows.get(s.index).map(|r| r.action.clone())) {
                launch(h,action,ctrl);
            }
        }
        VK_OEM_3 if ctrl && GetKeyState(VK_MENU as i32) >= 0 => launch(h,Action::Terminal,false),
        _ => return false,
    }
    repaint(h);
    true
}

unsafe extern "system" fn input(edit: HWND, m: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if m == WM_KEYDOWN && key(GetParent(edit),wp as u16) { return 0; }
    if m == WM_CHAR && matches!(wp, 13 | 27) { return 0; }
    DefSubclassProc(edit,m,wp,lp)
}

unsafe fn click(h: HWND, lp: LPARAM, twice: bool) {
    let edit = state(|s| s.edit);
    SetFocus(edit);
    let layout = paint::Layout::get(h);
    let x = (lp as i16) as i32;
    let y = ((lp >> 16) as i16) as i32;
    let (x,y) = layout.logical(x,y);
    if y < 205 {
        SendMessageW(edit,EM_SETSEL,0,-1);
    } else if (720..815).contains(&y) && x < 560 {
        launch(h,Action::Terminal,false);
    } else if (218..296).contains(&y) && x > 840 {
        key(h,VK_F3);
    } else if (305..655).contains(&y) && x < 810 {
        let row = ((y-305)/70) as usize;
        let valid = state(|s| {
            if s.top + row >= s.rows.len() { return false; }
            s.select(s.top + row);
            true
        });
        if valid && twice { key(h,VK_RETURN); }
    }
    repaint(h);
}

unsafe fn desktop_rect(h: HWND) {
    let (x,y,width,height) = super::virt();
    SetWindowPos(h,HWND_BOTTOM,x,y,width,height,SWP_NOACTIVATE | SWP_SHOWWINDOW);
    paint::resize(h);
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_CREATE => {
            let edit = CreateWindowExW(0,wide("EDIT").as_ptr(),ptr::null(),
                WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,0,0,0,0,h,ptr::null_mut(),GetModuleHandleW(ptr::null()),ptr::null());
            if edit.is_null() { return -1; }
            STATE.with_borrow_mut(|s| *s = Some(State::new(h,edit)));
            SetWindowSubclass(edit,Some(input),1,0);
            SendMessageW(edit,EM_SETLIMITTEXT,512,0);
            SendMessageW(edit,EM_SETCUEBANNER,1,wide(t!("Поиск файлов и приложений", "Search apps and files")).as_ptr() as isize);
            0
        }
        WM_WINDOWPOSCHANGING if !demo() => {
            let p = &mut *(lp as *mut WINDOWPOS);
            p.hwndInsertAfter = HWND_BOTTOM;
            p.flags |= SWP_NOACTIVATE;
            0
        }
        WM_SIZE if demo() => { paint::resize(h); 0 }
        WM_DISPLAYCHANGE | WM_DPICHANGED if !demo() => { desktop_rect(h); 0 }
        WM_SETTINGCHANGE if wp == SPI_SETWORKAREA as usize => { paint::resize(h); 0 }
        WM_SETFOCUS => {
            let edit = state(|s| s.edit);
            SetFocus(edit);
            PostMessageW(h,REFRESH,0,0);
            0
        }
        REFRESH => {
            state(|s| s.branch = model::branch(&s.root));
            repaint(h);
            0
        }
        WM_COMMAND if (wp >> 16) as u32 == EN_CHANGE => { change(h); 0 }
        WM_TIMER if wp == SEARCH => {
            KillTimer(h,SEARCH);
            state(|s| {
                if s.busy {
                    let _ = s.tx.send((next(),Job::Find(s.root.clone(),s.query.clone())));
                }
            });
            0
        }
        READY => { state(State::receive); repaint(h); 0 }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => { click(h,lp,m == WM_LBUTTONDBLCLK); 0 }
        WM_MOUSEWHEEL => { key(h,if (wp >> 16) as i16 > 0 { VK_UP } else { VK_DOWN }); 0 }
        WM_CONTEXTMENU if wp == h as usize => { launch(h,Action::Desktop,false); 0 }
        WM_ERASEBKGND => 1,
        WM_CTLCOLOREDIT => {
            SetBkColor(wp as HDC,paint::BG);
            SetTextColor(wp as HDC,paint::TEXT);
            state(|s| s.brush as isize)
        }
        WM_PAINT => { paint::draw(h); 0 }
        WM_PRINTCLIENT => { paint::render(h,wp as HDC); 0 }
        WM_CLOSE if demo() => { DestroyWindow(h); 0 }
        WM_CLOSE => { power::ask(); 0 }
        WM_DESTROY => {
            STATE.with_borrow_mut(|s| if let Some(s) = s.take() {
                DeleteObject(s.brush);
                DeleteObject(s.font);
            });
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h,m,wp,lp),
    }
}

pub(super) fn enabled() -> bool {
    !env::args().any(|s| s == "--classic")
        && !model::config().is_some_and(|p| p.join("classic-desktop").exists())
}

pub(super) unsafe fn run(preview: bool) -> bool {
    DEMO.store(preview,Ordering::Relaxed);
    let inst = GetModuleHandleW(ptr::null());
    let cls = wide(if preview { "EcoPreview" } else { "Progman" });
    let wc = WNDCLASSW { style: CS_DBLCLKS, lpfnWndProc: Some(proc), hInstance: inst,
        lpszClassName: cls.as_ptr(), hCursor: LoadCursorW(ptr::null_mut(),IDC_ARROW), ..Default::default() };
    if RegisterClassW(&wc) == 0 { return false; }
    let h = if preview {
        CreateWindowExW(0,cls.as_ptr(),wide("Terminal Eco").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,CW_USEDEFAULT,CW_USEDEFAULT,1200,680,
            ptr::null_mut(),ptr::null_mut(),inst,ptr::null())
    } else {
        CreateWindowExW(WS_EX_TOOLWINDOW,cls.as_ptr(),wide("rs-desktop").as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,0,0,1,1,ptr::null_mut(),ptr::null_mut(),inst,ptr::null())
    };
    if h.is_null() { UnregisterClassW(cls.as_ptr(),inst); return false; }
    if preview { ShowWindow(h,SW_SHOWMAXIMIZED); } else { desktop_rect(h); }
    let mut msg = MSG::default();
    while GetMessageW(&mut msg,ptr::null_mut(),0,0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    true
}
