//! The start panel: search and every installed program on one sheet of glass.
use super::*;
use shell::Program;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
pub const WIDTH: f32 = 640.;
pub const HEIGHT: f32 = 524.;
pub const COLUMNS: usize = 6;
pub const ROWS: usize = 4;
pub const PAD: f32 = 24.;
pub const TOP: f32 = 76.; // of the grid
pub const CELL: (f32, f32) = ((WIDTH - PAD * 2.) / COLUMNS as f32, 97.);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    App(usize), // position in the list
    Settings,
    Power,
    Field,
    Nothing,
}
fn hit(x: f32, y: f32) -> Hit {
    let (col, row) = ((x - PAD) / CELL.0, (y - TOP) / CELL.1);
    if col >= 0. && row >= 0. && col < COLUMNS as f32 && row < ROWS as f32 {
        return Hit::App(row as usize * COLUMNS + col as usize);
    }
    if (16. ..64.).contains(&y) && x > PAD && x < WIDTH - PAD {
        return Hit::Field;
    }
    match (x, y > HEIGHT - 58.) {
        (x, true) if x > WIDTH - 62. => Hit::Power,
        (x, true) if x > WIDTH - 106. => Hit::Settings,
        _ => Hit::Nothing,
    }
}
/// Programs for a query, best first: name begins with it, a word does, it is somewhere inside.
fn find(apps: &[Program], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let mut found: Vec<(usize, usize)> = vec![];
    for (i, p) in apps.iter().enumerate() {
        let name = p.name.to_lowercase();
        if !query.split_whitespace().all(|w| name.contains(w)) {
            continue;
        }
        let word = || name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&query));
        found.push((if name.starts_with(&query) { 0 } else if word() { 1 } else { 2 }, i));
    }
    found.sort();
    found.into_iter().map(|f| f.1).collect()
}

pub struct Panel {
    pub sheet: Sheet,
    pub apps: Arc<Vec<Program>>,
    pub query: String,
    pub list: Vec<usize>,
    pub seat: f32, // the scroll position in rows, on its way to goal
    goal: f32,
    drawn: HashMap<usize, Vec<u32>>, // pictures of the rows around it
    ink: bool,                       // and whether they are for light glass
    marks: Vec<u32>,                 // everything that lies on the glass
    veil: Vec<u32>,                  // but the shade, which never changes
    pub pick: usize,
    pub hover: Hit,
    since: Instant,
    typed: Instant,
    pub caret: Option<bool>, // Some while typing goes here; blinks
}
impl Panel {
    pub fn new(glass: Widget) -> Self {
        Self {
            sheet: Sheet::new(glass, 7.),
            apps: Arc::default(),
            query: String::new(),
            list: vec![],
            seat: 0.,
            goal: 0.,
            drawn: HashMap::new(),
            ink: false,
            marks: vec![],
            veil: vec![],
            pick: 0,
            hover: Hit::Nothing,
            since: Instant::now(),
            typed: Instant::now(),
            caret: None,
        }
    }
    pub fn window(&self) -> HWND {
        self.sheet.glass.hwnd
    }
    /// Its place: centred, above the dock.
    pub unsafe fn toggle(&mut self, middle: i32, bottom: i32, s: f32) {
        if self.sheet.open {
            self.sheet.open = false;
            return;
        }
        self.sheet.shape((WIDTH, HEIGHT, 34.), |w, h| POINT { x: middle - w / 2, y: (bottom - h).max(0) }, s);
        self.sheet.still(self.sheet.glass.body());
        self.sheet.raise(tr("Start", "Пуск"), 0);
        self.apps = SHARED.lock().unwrap().apps.clone();
        self.query.clear();
        self.since = Instant::now();
        self.search();
        self.sheet.appear();
        self.sheet.focus();
    }
    /// The panel over a picture, without touching the desktop.
    pub unsafe fn preview(&mut self, f: &Frame, bottom: i32, s: f32, query: &str) -> (POINT, i32, Vec<u32>) {
        self.sheet.shape((WIDTH, HEIGHT, 34.), |w, h| POINT { x: (f.w - w) / 2, y: bottom - h }, s);
        self.sheet.over(f);
        self.apps = SHARED.lock().unwrap().apps.clone();
        self.query = query.into();
        self.search();
        self.sheet.picture()
    }
    fn search(&mut self) {
        self.typed = Instant::now(); // solid while typing
        self.caret = Some(true);
        self.list = find(&self.apps, &self.query);
        (self.seat, self.goal, self.pick, self.hover) = (0., 0., 0, Hit::Nothing);
        self.drawn.clear();
        self.paint();
    }
    pub fn paint(&mut self) {
        let (l, s) = (&self.sheet.glass.lens, self.sheet.glass.scale);
        let (w, m, bw, light) = (l.w, l.m, l.bw, l.bright);
        if self.ink != light || self.veil.len() != (w * l.h) as usize {
            self.ink = light;
            self.veil = self.sheet.draw(|p| p.veil());
            self.drawn.clear();
        }
        let mut marks = self.sheet.draw(|p| p.start(self));
        let high = (CELL.1 * s).ceil() as i32;
        let (first, last) = (self.seat as usize, (self.seat + ROWS as f32).ceil() as usize);
        self.drawn.retain(|r, _| r + 6 > first && *r < last + 6);
        let (top, end) = (m + (TOP * s) as i32, m + ((TOP + CELL.1 * ROWS as f32) * s) as i32);
        for r in first..last.min(self.rows()) {
            if !self.drawn.contains_key(&r) {
                let mut px = vec![0; (bw * high) as usize];
                let mut p = Paint::new(&mut px, bw, high, s, 0.);
                p.light = light;
                p.row(self, r);
                drop(p);
                self.drawn.insert(r, px);
            }
            let y0 = m + ((TOP + (r as f32 - self.seat) * CELL.1) * s).round() as i32;
            for (y, line) in (y0..).zip(self.drawn[&r].chunks(bw as usize)) {
                // Rows melt away at the ends of the list.
                let near = (y - top).min(end - 1 - y);
                if near < 0 {
                    continue;
                }
                let k = (near * 255 / (8. * s) as i32).min(255) as u32;
                for (o, &p) in marks[(y * w + m) as usize..].iter_mut().zip(line).filter(|(_, p)| **p != 0) {
                    *o = lens::over(lens::scale(p, k), *o);
                }
            }
        }
        self.marks = marks;
        self.show();
    }
    fn show(&mut self) {
        self.sheet.put(self.veil.clone(), &[], &[], &self.marks);
    }
    /// New things behind the glass: what lies on it stays as it is.
    pub fn live(&mut self, f: &Frame) {
        if self.sheet.live(f) {
            if self.ink == self.sheet.glass.lens.bright { self.show() } else { self.paint() }
        }
    }
    /// One animation step; true while something moves.
    pub unsafe fn step(&mut self, dt: f32) -> bool {
        if self.sheet.open && self.since.elapsed() > Duration::from_millis(400) && GetForegroundWindow() != self.sheet.glass.hwnd {
            self.sheet.open = false; // the user went elsewhere
        }
        let active = self.sheet.open && GetForegroundWindow() == self.sheet.glass.hwnd;
        let caret = active.then(|| (self.typed.elapsed().as_millis() / 530).is_multiple_of(2));
        if self.sheet.open {
            let apps = SHARED.lock().unwrap().apps.clone();
            let more = !Arc::ptr_eq(&apps, &self.apps); // icons have arrived
            if more {
                self.apps = apps;
                self.list = find(&self.apps, &self.query);
                self.drawn.clear();
            }
            let moved = self.seat != self.goal;
            if moved {
                self.seat += (self.goal - self.seat) * (1. - (-dt * 16.).exp());
                if (self.goal - self.seat).abs() < 0.004 {
                    self.seat = self.goal;
                }
                let mut at = zeroed();
                GetCursorPos(&mut at);
                self.hover = self.at(at); // another program came under the mouse
            }
            if moved || more || caret != self.caret {
                self.caret = caret;
                self.paint();
            }
        }
        self.sheet.fade(dt) | (self.sheet.open && self.seat != self.goal)
    }
    fn at(&self, p: POINT) -> Hit {
        let (x, y) = self.sheet.inside(p);
        if !(0. ..WIDTH).contains(&x) || !(0. ..HEIGHT).contains(&y) {
            return Hit::Nothing;
        }
        match hit(x, y) {
            Hit::App(i) => {
                let row = ((y - TOP) / CELL.1 + self.seat) as usize;
                let i = row * COLUMNS + i % COLUMNS;
                if i < self.list.len() { Hit::App(i) } else { Hit::Nothing }
            }
            h => h,
        }
    }
    pub fn rows(&self) -> usize {
        self.list.len().div_ceil(COLUMNS)
    }
    /// The next steps move there.
    fn scroll(&mut self, row: f32) {
        self.goal = row.clamp(0., self.rows().saturating_sub(ROWS) as f32);
    }
    fn choose(&mut self, pick: usize) {
        self.pick = pick.min(self.list.len().saturating_sub(1));
        let line = self.pick / COLUMNS;
        self.scroll((self.goal.round() as usize).clamp((line + 1).saturating_sub(ROWS), line) as f32);
        self.paint();
    }
    fn run(&mut self, i: usize) {
        if let Some(&n) = self.list.get(i) {
            bar::launch(&self.apps[n].open);
        } else if !self.query.trim().is_empty() {
            // No such program: let Explorer look through the files.
            let words: String = self.query.trim().chars().filter(|c| !"&%\"<>|".contains(*c)).collect();
            bar::launch(&format!("search-ms:query={words}"));
        } else {
            return;
        }
        self.sheet.open = false;
    }
    /// True when the message was for the panel and is dealt with.
    pub unsafe fn pressed(&mut self, msg: &MSG) -> bool {
        match msg.message {
            WM_MOUSEMOVE => {
                let h = self.at(msg.pt);
                FIELD.store(h == Hit::Field, Relaxed);
                if h != self.hover {
                    self.hover = h;
                    self.paint();
                }
            }
            WM_LBUTTONUP => match self.at(msg.pt) {
                Hit::App(i) => self.run(i),
                Hit::Settings => {
                    bar::launch("ms-settings:");
                    self.sheet.open = false;
                }
                Hit::Power => self.power(msg.pt),
                Hit::Field => {
                    self.typed = Instant::now();
                    SetForegroundWindow(self.sheet.glass.hwnd);
                    SetFocus(self.sheet.glass.hwnd);
                }
                Hit::Nothing => (),
            },
            WM_MOUSEWHEEL => {
                // A notch of a wheel is 120 and moves a row; a touchpad sends many small ones.
                self.scroll(self.goal - (msg.wParam >> 16) as i16 as f32 / 120.);
            }
            WM_KEYDOWN => match msg.wParam as u16 {
                VK_ESCAPE => self.sheet.open = false,
                VK_RETURN => self.run(self.pick),
                VK_LEFT => self.choose(self.pick.saturating_sub(1)),
                VK_RIGHT => self.choose(self.pick + 1),
                VK_UP => self.choose(self.pick.saturating_sub(COLUMNS)),
                VK_DOWN => self.choose(self.pick + COLUMNS),
                _ => return false, // on to WM_CHAR
            },
            WM_CHAR => {
                match char::from_u32(msg.wParam as u32) {
                    Some('\u{8}') => {
                        self.query.pop();
                    }
                    Some(c) if !c.is_control() && self.query.chars().count() < 60 => self.query.push(c),
                    _ => return true,
                }
                self.search();
            }
            WM_RBUTTONUP | WM_LBUTTONDOWN => (),
            _ => return false,
        }
        true
    }
    unsafe fn power(&mut self, at: POINT) {
        let m = CreatePopupMenu();
        let names = [tr("Lock", "Заблокировать"), tr("Sleep", "Спящий режим"), tr("Restart", "Перезагрузка"), tr("Shut down", "Завершение работы")];
        for (i, n) in names.iter().enumerate() {
            AppendMenuW(m, 0, i + 1, wide(n).as_ptr());
        }
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_BOTTOMALIGN, at.x, at.y, 0, self.sheet.glass.hwnd, null());
        DestroyMenu(m);
        let shutdown = |how: &str| {
            let _ = Command::new("shutdown").args([how, "/t", "0"]).creation_flags(CREATE_NO_WINDOW).spawn();
        };
        self.sheet.open = id == 0;
        match id {
            1 => {
                LockWorkStation();
            }
            2 => {
                SetSuspendState(false, false, false);
            }
            3 => shutdown("/r"),
            4 => shutdown("/s"),
            _ => (),
        }
    }
}

/// The mouse is over the search field.
pub static FIELD: AtomicBool = AtomicBool::new(false);

// ---------- the Win key ----------
pub static CATCH: AtomicBool = AtomicBool::new(false); // off without the dock and over games
static UI: AtomicU32 = AtomicU32::new(0);
static ALONE: AtomicBool = AtomicBool::new(false);
static HELD: AtomicBool = AtomicBool::new(false);
pub static LEVELS: AtomicBool = AtomicBool::new(false); // the volume keys are ours
pub static WIN_A: AtomicBool = AtomicBool::new(false);
static LAST: AtomicU32 = AtomicU32::new(0);
/// Looks at the Win and volume keys only. Win with another key goes on to Windows, except
/// Win+S, Win+K, Win+Space, and Win+A if the settings say so.
unsafe extern "system" fn keys(code: i32, what: WPARAM, info: LPARAM) -> LRESULT {
    let k = &*(info as *const KBDLLHOOKSTRUCT);
    let key = k.vkCode as u16;
    if code == HC_ACTION as i32 && LEVELS.load(Relaxed) && (VK_VOLUME_MUTE..=VK_VOLUME_UP).contains(&key) {
        // Taken over whole: Windows never gets to show its own box.
        let down = what as u32 == WM_KEYDOWN || what as u32 == WM_SYSKEYDOWN;
        let again = LAST.swap(if down { key as u32 } else { 0 }, Relaxed) == key as u32;
        if down && !(again && key == VK_VOLUME_MUTE) {
            let way = [0isize, -1, 1][(key - VK_VOLUME_MUTE) as usize];
            PostThreadMessageW(UI.load(Relaxed), LEVEL, way as WPARAM, 0);
        }
        return 1;
    }
    if code == HC_ACTION as i32 && k.flags & LLKHF_INJECTED == 0 {
        let down = matches!(what as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let ask = |what: u32| PostThreadMessageW(UI.load(Relaxed), what, 0, 0);
        // An unassigned key in between keeps Explorer from opening its own menu.
        const BLANK: u16 = 0xe8;
        match key {
            VK_LWIN | VK_RWIN if down => {
                if !HELD.swap(true, Relaxed) {
                    ALONE.store(true, Relaxed);
                }
            }
            win @ (VK_LWIN | VK_RWIN) => {
                HELD.store(false, Relaxed);
                if ALONE.swap(false, Relaxed) && CATCH.load(Relaxed) {
                    bar::keys(&[(BLANK, true), (BLANK, false), (win, false)]);
                    ask(OPEN_START);
                    return 1;
                }
            }
            83 | 65 if (key == 83 || WIN_A.load(Relaxed)) && down && HELD.load(Relaxed) && CATCH.load(Relaxed) && GetAsyncKeyState(VK_SHIFT as i32) >= 0 => {
                if ALONE.swap(false, Relaxed) {
                    bar::keys(&[(BLANK, true), (BLANK, false)]);
                    ask(if key == 83 { OPEN_START } else { OPEN_CENTRE });
                }
                return 1;
            }
            32 | 75 if down && HELD.load(Relaxed) && CATCH.load(Relaxed) => {
                if ALONE.swap(false, Relaxed) {
                    bar::keys(&[(BLANK, true), (BLANK, false)]);
                } else if key == 75 {
                    return 1; // held down
                }
                ask(if key == 32 { NEXT_LANG } else { OPEN_BLUE });
                return 1;
            }
            _ if down => ALONE.store(false, Relaxed),
            _ => (),
        }
    }
    CallNextHookEx(null_mut(), code, what, info)
}
pub fn watch_keys(ui: u32) {
    UI.store(ui, Relaxed);
    unsafe {
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keys), GetModuleHandleW(null()), 0);
        let mut m = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {}
    }
}

#[test]
fn finds_programs() {
    let apps: Vec<Program> = ["Visual Studio", "Ableton Live", "Studio One", "Paint", "Мой телефон"]
        .iter()
        .map(|n| Program { name: n.to_string(), ..Default::default() })
        .collect();
    assert_eq!(find(&apps, "studio"), [2, 0]);
    assert_eq!(find(&apps, "live ab"), [1]);
    assert_eq!(find(&apps, "ТЕЛ"), [4]);
    assert_eq!(find(&apps, "").len(), 5);
    assert!(find(&apps, "zzz").is_empty());
}
#[test]
fn clicks_land() {
    assert_eq!(hit(PAD + 1., TOP + 1.), Hit::App(0));
    assert_eq!(hit(WIDTH - PAD - 1., TOP + CELL.1 * 4. - 1.), Hit::App(23));
    assert_eq!(hit(WIDTH - 40., HEIGHT - 30.), Hit::Power);
    assert_eq!(hit(WIDTH - 84., HEIGHT - 30.), Hit::Settings);
    assert_eq!(hit(100., 30.), Hit::Field);
    assert_eq!(hit(200., HEIGHT - 30.), Hit::Nothing);
}

#[test]
#[ignore = "timing, run by hand"]
fn panel_speed() {
    unsafe {
        let (mut t, input) = (0, GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() });
        GdiplusStartup(&mut t, &input, null_mut());
        let f = |k: u32| Frame { px: (0..1920 * 1080u32).map(|i| (i * k) | 0xff000000).collect(), w: 1920, h: 1080, x: 0, y: 0 };
        let frames = [f(1), f(3)];
        let app = Program { name: "Some program".into(), tile: Arc::new(vec![0xff336699; (shell::TILE * shell::TILE) as usize]), ..Default::default() };
        SHARED.lock().unwrap().apps = Arc::new(vec![app; 120]);
        let mut p = Panel::new(bar::pane());
        p.preview(&frames[0], 980, 1.25, "");
        p.sheet.open = true;
        p.sheet.area = p.sheet.glass.body();
        let mut run = |what: &str, act: fn(&mut Panel, usize, &[Frame; 2])| {
            let t = Instant::now();
            (0..40).for_each(|i| act(&mut p, i, &frames));
            println!("{what} {:.1} ms", t.elapsed().as_secs_f32() * 25.);
        };
        run("marks", |p, _, _| drop(p.sheet.draw(|q| q.start(p))));
        run("scroll", |p, i, _| {
            p.seat = i as f32 / 20.;
            p.paint()
        });
        run("live", |p, i, f| {
            p.live(&f[i % 2]);
        });
        run("live without paint", |p, i, f| {
            p.sheet.live(&f[i % 2]);
        });
    }
}
