//! Direct GDI rendering. No retained desktop bitmap or repaint timer.
use super::*;

const fn rgb(hex: u32) -> u32 { hex.swap_bytes() >> 8 }
pub(super) const BG: u32 = rgb(0x0b1119);
pub(super) const TEXT: u32 = rgb(0xf3f2eb);
const MINT: u32 = rgb(0x73f4b7);
const DIM: u32 = rgb(0xabb6c6);
const BLUE: u32 = rgb(0xa7bbff);
const GOLD: u32 = rgb(0xffb951);
const EDGE: u32 = rgb(0x364051);
const SELECTED: u32 = rgb(0x123329);

pub(super) struct Layout { x: i32, y: i32, scale: f64 }
impl Layout {
    pub(super) unsafe fn get(h: HWND) -> Self {
        let mut r = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA,0,(&raw mut r).cast(),0);
        let mut origin = POINT { x: r.left, y: r.top };
        if demo() {
            GetClientRect(h,&mut r);
            origin = POINT::default();
        } else {
            ScreenToClient(h,&mut origin);
        }
        let (width,height) = ((r.right-r.left).max(1),(r.bottom-r.top).max(1));
        let scale = (width as f64 / 1720.).min(height as f64 / 840.).max(0.25);
        Self { x: origin.x+(width-(1720.*scale) as i32)/2,
            y: origin.y+(height-(840.*scale) as i32)/2,scale }
    }
    fn px(&self,x: i32) -> i32 { (x as f64*self.scale).round() as i32 }
    fn rect(&self,x: i32,y: i32,w: i32,h: i32) -> RECT {
        RECT { left: self.x+self.px(x),top: self.y+self.px(y),
            right: self.x+self.px(x+w),bottom: self.y+self.px(y+h) }
    }
    pub(super) fn logical(&self,x: i32,y: i32) -> (i32,i32) {
        (((x-self.x) as f64/self.scale) as i32, ((y-self.y) as f64/self.scale) as i32)
    }
}

unsafe fn font(height: i32, bold: bool, icon: bool) -> HFONT {
    let face = if icon { "Segoe MDL2 Assets" } else { "Cascadia Mono" };
    CreateFontW(-height,0,0,0,if bold { 600 } else { 400 },0,0,0,DEFAULT_CHARSET as u32,
        0,0,CLEARTYPE_QUALITY as u32,0,wide(face).as_ptr())
}

pub(super) unsafe fn resize(h: HWND) {
    let l = Layout::get(h);
    let r = l.rect(157,115,1110,80);
    let f = font(l.px(54),true,false);
    let (edit,old) = state(|s| (s.edit,std::mem::replace(&mut s.font,f)));
    SendMessageW(edit,WM_SETFONT,f as usize,1);
    if !old.is_null() { DeleteObject(old); }
    MoveWindow(edit,r.left,r.top,r.right-r.left,r.bottom-r.top,1);
    repaint(h);
}

struct Canvas {
    dc: HDC,
    l: Layout,
    fonts: Vec<((i32,bool,bool),HFONT)>,
}
impl Canvas {
    unsafe fn fill(&self,x: i32,y: i32,width: i32,height: i32,color: u32) {
        SetDCBrushColor(self.dc,color);
        FillRect(self.dc,&self.l.rect(x,y,width,height),GetStockObject(DC_BRUSH));
    }
    unsafe fn label(&mut self,x: i32,y: i32,width: i32,size: i32,color: u32,text: &str,bold: bool,icon: bool) -> i32 {
        let key = (size,bold,icon);
        let f = match self.fonts.iter().find(|(k,_)| *k == key) {
            Some((_,f)) => *f,
            None => {
                let f = font(self.l.px(size),bold,icon);
                self.fonts.push((key,f));
                f
            }
        };
        SelectObject(self.dc,f);
        SetTextColor(self.dc,color);
        let mut s = wide(text);
        let count = s.len() as i32-1;
        let mut bounds = self.l.rect(x,y,width,size+13);
        DrawTextW(self.dc,s.as_mut_ptr(),count,&mut bounds,DT_SINGLELINE|DT_VCENTER|DT_NOPREFIX|DT_END_ELLIPSIS);
        let mut measure = SIZE::default();
        GetTextExtentPoint32W(self.dc,s.as_ptr(),count,&mut measure);
        ((measure.cx as f64/self.l.scale).round() as i32).min(width)
    }
    unsafe fn text(&mut self,x: i32,y: i32,width: i32,size: i32,color: u32,text: &str) {
        self.label(x,y,width,size,color,text,false,false);
    }
    unsafe fn icon(&mut self,x: i32,y: i32,size: i32,color: u32,s: &str) {
        self.label(x,y,size+10,size,color,s,false,true);
    }
    unsafe fn keycap(&mut self,x: i32,y: i32,width: i32,key: &str) {
        let r = self.l.rect(x,y,width,46);
        SetDCBrushColor(self.dc,MINT);
        FrameRect(self.dc,&r,GetStockObject(DC_BRUSH));
        self.text(x+13,y+4,width-19,24,TEXT,key);
    }
    unsafe fn row(&mut self,y: i32,row: &Row,selected: bool,query: &str) {
        if selected {
            self.fill(106,y,674,64,SELECTED);
            self.fill(106,y,5,64,MINT);
            self.icon(729,y+11,25,MINT,"\u{e751}");
        }
        let glyph = match &row.action {
            Action::Folder | Action::Desktop => "\u{e8da}",
            Action::Terminal => "\u{e756}",
            Action::Code => "\u{e943}",
            Action::File(_) if row.directory => "\u{e8da}",
            Action::File(p) => match p.extension().and_then(|s| s.to_str()) {
                Some("rs" | "js" | "py") => "\u{e943}",
                Some("csv") => "\u{e80a}",
                Some("lnk" | "exe") => "\u{e71d}",
                _ => "\u{e8a5}",
            },
        };
        self.icon(135,y+12,28,if selected { MINT } else { BLUE },glyph);
        let name = &row.label;
        if !selected && !query.is_empty() && query.is_ascii() && name.is_ascii() &&
            let Some(i) = name.to_ascii_lowercase().find(&query.to_ascii_lowercase()) && i+query.len() < 30 {
            let end = i+query.len();
            let dx = self.label(187,y+9,530,30,TEXT,&name[..i],false,false);
            let n = self.label(187+dx,y+9,530-dx,30,GOLD,&name[i..end],false,false);
            self.text(187+dx+n,y+9,530-dx-n,30,TEXT,&name[end..]);
        } else {
            self.label(187,y+9,525,30,TEXT,name,selected,false);
        }
    }
    unsafe fn right(&mut self,s: &State) {
        self.icon(875,240,26,DIM,"\u{e7b3}");
        self.text(923,238,365,24,DIM,t!("ПРОСМОТР", "PREVIEW"));
        self.keycap(1430,235,60,"F3");
        self.text(1506,240,120,22,DIM,if s.preview { t!("Скрыть","Hide") } else { t!("Показать","Show") });
        let Some(row) = s.rows.get(s.index) else { return };
        let text = &s.lines;
        let heading = text.first().and_then(|l| l.strip_prefix("# "));
        self.label(875,303,737,39,TEXT,heading.unwrap_or(&row.label),true,false);
        if !s.preview || !matches!(row.action,Action::File(_)) {
            let short = if row.detail.chars().count() > 50 {
                format!("…{}",row.detail.chars().rev().take(48).collect::<Vec<_>>().into_iter().rev().collect::<String>())
            } else { row.detail.clone() };
            self.text(875,378,738,23,BLUE,&short);
            self.fill(875,449,731,1,EDGE);
            let hint = match row.action {
                Action::File(_) => t!("Открыть файл или приложение", "Open file or app"),
                Action::Terminal => t!("Запустить терминал здесь", "Start a terminal here"),
                Action::Code => t!("Открыть проект", "Open this project"),
                _ => t!("Открыть папку", "Open folder"),
            };
            self.text(875,485,110,24,MINT,"Enter");
            self.text(995,485,625,24,TEXT,hint);
            if matches!(row.action,Action::File(_)) {
                self.text(875,548,195,23,MINT,"Ctrl + Enter");
                self.text(1090,548,515,23,TEXT,t!("Открыть папку","Open containing folder"));
            } else {
                self.text(875,550,730,21,DIM,t!("Введите путь к папке","Type a folder path to change projects"));
            }
            return;
        }
        let mut y = 372;
        let mut first = true;
        for line in text.iter().skip(usize::from(heading.is_some())) {
            if y > 632 { break; }
            if line.trim().is_empty() { y += 10; continue; }
            if line.starts_with('|') {
                if line.chars().all(|c| matches!(c,'-'|':'|' '|'|')) { continue; }
                for (i,cell) in line.trim_matches('|').split('|').take(3).enumerate() {
                    let color = if first { DIM } else if i == 2 { MINT } else { TEXT };
                    self.text(875+i as i32*246,y,232,23,color,cell.trim());
                }
                if first { self.fill(875,y+40,727,1,EDGE); first = false; }
                y += 49;
            } else {
                self.text(875,y,725,22,DIM,line);
                y += 37;
            }
        }
    }
    unsafe fn screen(&mut self,s: &State) {
        self.icon(96,39,34,BLUE,"\u{e8da}");
        let n = self.label(149,33,680,34,TEXT,&model::basename(&s.root),true,false);
        if !s.branch.is_empty() {
            self.fill(183+n,42,1,33,EDGE);
            self.icon(217+n,43,24,BLUE,"\u{e8ad}");
            self.text(258+n,38,1140-n,26,BLUE,&s.branch);
        }
        self.icon(1513,44,20,MINT,"\u{e73e}");
        self.text(1552,35,90,29,MINT,"Eco");
        self.icon(90,122,47,MINT,"\u{e76c}");
        self.keycap(1363,129,78,"Alt");
        self.text(1457,131,30,28,DIM,"+");
        self.keycap(1492,129,111,"Space");
        self.fill(95,204,1510,3,MINT);
        let home = s.query.trim().is_empty();
        let title = if home { t!("ПРОДОЛЖИТЬ","CONTINUE") } else { t!("РЕЗУЛЬТАТЫ","RESULTS") };
        self.text(99,238,370,24,DIM,title);
        if !home && !s.busy {
            self.text(569,238,225,22,DIM,&format!("{} / {}",(s.index+1).min(s.rows.len()),s.rows.len()));
        }
        if s.rows.is_empty() {
            self.text(106,320,670,29,TEXT,if s.busy { t!("Поиск…","Searching…") } else { t!("Нет результатов","No matches") });
        }
        for (i,row) in s.rows.iter().skip(s.top).take(ROWS).enumerate() {
            self.row(305+i as i32*70,row,i+s.top==s.index,s.query.trim());
        }
        self.fill(821,240,1,430,EDGE);
        self.right(s);
        self.fill(95,704,1510,1,EDGE);
        self.icon(95,744,26,MINT,"\u{e756}");
        self.text(145,738,245,25,TEXT,t!("Терминал","Open terminal"));
        self.text(395,738,185,24,DIM,"Ctrl + \u{60}");
        self.icon(872,744,21,MINT,"\u{e74a}");
        self.icon(900,744,21,MINT,"\u{e74b}");
        self.text(940,740,195,23,DIM,t!("Выбор","Navigate"));
        self.text(1137,739,105,24,MINT,"Enter");
        self.text(1243,740,142,23,DIM,t!("Открыть","Open"));
        self.text(1401,739,75,24,MINT,"Esc");
        self.text(1476,740,140,23,DIM,t!("Назад","Back"));
    }
}

pub(super) unsafe fn render(h: HWND,dc: HDC) {
    let saved = SaveDC(dc);
    let mut bounds = RECT::default();
    GetClientRect(h,&mut bounds);
    state(|s| {
        FillRect(dc,&bounds,s.brush);
        SetBkMode(dc,TRANSPARENT as i32);
        let mut canvas = Canvas { dc,l: Layout::get(h),fonts: Vec::new() };
        canvas.screen(s);
        RestoreDC(dc,saved);
        for (_,f) in canvas.fonts { DeleteObject(f); }
    });
}

pub(super) unsafe fn draw(h: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(h,&mut ps);
    render(h,dc);
    EndPaint(h,&ps);
}
