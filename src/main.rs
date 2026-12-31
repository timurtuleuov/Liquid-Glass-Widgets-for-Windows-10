#![windows_subsystem = "windows"]
//! Liquid glass desktop widgets. The UI thread draws; workers capture the wallpaper,
//! poll the media session and fetch weather, then hand results over through SHARED.
use std::{
    f32::consts::PI,
    fs,
    mem::zeroed,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    ptr::{null, null_mut},
    result::Result::Ok, // GDI+ exports a constant of the same name
    sync::{
        mpsc::{channel, Receiver, Sender},
        Arc, LazyLock, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::{
    w,
    Win32::{
        Foundation::*,
        Globalization::*,
        Graphics::{Dwm::*, Gdi::*, GdiPlus::*},
        Storage::{FileSystem::GetDiskFreeSpaceExW, Xps::PrintWindow},
        System::{
            LibraryLoader::*, Power::*, Registry::*, Shutdown::LockWorkStation, SystemInformation::*, Threading::*,
        },
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};
mod bar;
mod control;
mod glass;
mod lens;
mod lists;
mod music;
mod paint;
mod sheet;
mod shell;
mod sources;
mod start;
mod tasks;
use glass::{blur, demo, Canvas};
use bar::Bar;
use lens::{Lens, RADIUS};
use lists::Page;
use paint::Paint;
use sheet::{Bead, Sheet};
use sources::*;

const CLASS: *const u16 = w!("LiquidGlassWidget");
const MARGIN: f32 = 26.; // room for the drop shadow, logical px
const SMALL: f32 = 158.;
const WIDE: f32 = 334.;
const GAP: f32 = 18.;
const NEW_FRAME: u32 = WM_APP;
const NEW_DATA: u32 = WM_APP + 1;
const OPEN_START: u32 = WM_APP + 2;
const OPEN_CENTRE: u32 = WM_APP + 3;
const LEVEL: u32 = WM_APP + 4; // a volume key: 1 up, -1 down, 0 mute
const NEXT_LANG: u32 = WM_APP + 5;
const OPEN_BLUE: u32 = WM_APP + 6;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}
/// Previews are for everyone: in English, with nothing of this computer's owner in them.
static PREVIEW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn public() -> bool {
    PREVIEW.load(std::sync::atomic::Ordering::Relaxed)
}
/// The interface follows the Windows display language: Russian or English.
fn tr(en: &'static str, ru: &'static str) -> &'static str {
    if !public() && unsafe { GetUserDefaultUILanguage() } & 0x3ff == 0x19 { ru } else { en }
}
/// For dates and times: null is the user's own.
fn region() -> *const u16 {
    if public() { w!("en-US") } else { null() }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Clock,
    Weather,
    Media,
    Calendar,
    System,
    Tasks,
    Timer,
    Taskbar,
}
use Kind::*;
// kind, settings key, column, row, width
const ALL: [(Kind, &str, f32, f32, f32); 7] = [
    (Clock, "clock", 0., 0., SMALL),
    (Weather, "weather", 1., 0., SMALL),
    (Media, "media", 0., 1., WIDE),
    (Calendar, "calendar", 0., 2., SMALL),
    (System, "system", 1., 2., SMALL),
    (Tasks, "tasks", 0., 3., WIDE),
    (Timer, "timer", -1., 3., SMALL),
];
impl Kind {
    fn title(self) -> &'static str {
        match self {
            Clock => tr("Clock", "Часы"),
            Weather => tr("Weather", "Погода"),
            Media => tr("Now Playing", "Сейчас играет"),
            Calendar => tr("Calendar", "Календарь"),
            System => tr("System", "Система"),
            Tasks => tr("Tasks", "Задачи"),
            Timer => tr("Timer", "Таймер"),
            Taskbar => tr("Glass taskbar", "Стеклянная панель задач"),
        }
    }
}

struct Widget {
    kind: Kind,
    key: &'static str,
    size: f32,
    hwnd: HWND,
    pos: POINT, // top-left of the window, shadow margin included
    dy: i32, // shown this much lower, while the taskbar slides
    on: bool,
    scale: f32,
    lens: Lens,
    layer: Vec<u32>, // premultiplied text and icons
    back: Vec<u32>,  // last wallpaper crop, to skip identical frames
    soft: Vec<u32>, // the same, blurred
    out: Option<Canvas>,
    adapt: bool,  // turns light over bright things
    inked: bool,  // the layer is drawn in dark ink
}
impl Widget {
    fn rescale(&mut self, scale: f32) {
        self.scale = scale;
        self.lens = Lens::new(self.size, SMALL, MARGIN, scale, RADIUS);
        self.back.clear();
        self.out = None;
    }
    fn repaint(&mut self, data: &Data) {
        self.layer = vec![0; (self.lens.w * self.lens.h) as usize];
        let p = Paint::new(&mut self.layer, self.lens.w, self.lens.h, self.scale, MARGIN);
        match self.kind {
            Clock => p.clock(data),
            Weather => p.weather(data),
            Media => p.media(data),
            Calendar => p.calendar(data),
            System => p.system(data),
            Tasks => p.tasks(data),
            Timer => p.timer(data),
            Taskbar => (),
        }
    }
    /// Returns a finished premultiplied picture, or None if nothing changed.
    fn compose(&mut self, frame: &Frame, frosted: bool, force: bool) -> Option<&mut Canvas> {
        let l = &self.lens;
        let at = POINT { x: self.pos.x + l.m, y: self.pos.y + l.m };
        let crop = frame.crop(at, l.bw, l.bh);
        if !force && crop == self.back {
            return None;
        }
        if crop != self.back {
            if self.adapt {
                self.lens.bright = lens::bright(&crop, self.lens.bright);
            }
            self.soft = crop.clone();
            self.back = crop;
            let l = &self.lens;
            let radius = if frosted { 12. } else if self.kind == Taskbar { 2.2 } else { 1.6 };
            blur(&mut self.soft, l.bw as _, l.bh as _, (radius * self.scale).round() as _);
        }
        let src = std::mem::take(&mut self.soft);
        self.cast(&src);
        self.soft = src;
        self.out.as_mut()
    }
    /// The glass over src, with the layer on it.
    fn cast(&mut self, src: &[u32]) -> &mut Canvas {
        let l = &self.lens;
        let out = self.out.get_or_insert_with(|| {
            let mut c = unsafe { Canvas::new(l.w, l.h) };
            for (p, &a) in c.pixels().iter_mut().zip(&l.shadow) {
                *p = (a as u32) << 24;
            }
            c
        });
        l.shade(src, &self.layer, out.pixels());
        out
    }
    fn draw(&mut self, frame: &Frame, frosted: bool, force: bool) {
        if !self.on || self.hwnd.is_null() {
            return;
        }
        let (hwnd, pos) = (self.hwnd, POINT { x: self.pos.x, y: self.pos.y + self.dy });
        let Some(c) = self.compose(frame, frosted, force) else {
            return;
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as _,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as _,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                null_mut(),
                &pos,
                &SIZE { cx: c.w, cy: c.h },
                c.dc,
                &POINT { x: 0, y: 0 },
                0,
                &blend,
                ULW_ALPHA,
            );
        }
    }
    /// Visible glass, without the shadow margin.
    fn body(&self) -> RECT {
        let l = &self.lens;
        rect(self.pos.x + l.m, self.pos.y + l.m, l.bw, l.bh)
    }
}

fn meet(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}
/// The nearest place in the area where it lies on none of the others; None if it can stay or there is none.
fn free(me: RECT, others: &[RECT], area: RECT, gap: i32) -> Option<POINT> {
    if !others.iter().any(|o| meet(&me, o)) {
        return None;
    }
    let (w, h) = (me.right - me.left, me.bottom - me.top);
    let (mut xs, mut ys) = (vec![me.left, area.left + gap, area.right - gap - w], vec![me.top, area.top + gap, area.bottom - gap - h]);
    for o in others {
        xs.extend([o.left - gap - w, o.right + gap, o.left, o.right - w]);
        ys.extend([o.top - gap - h, o.bottom + gap, o.top, o.bottom - h]);
    }
    let all = xs.iter().flat_map(|&x| ys.iter().map(move |&y| POINT { x, y }));
    all.filter(|p| {
        let r = rect(p.x, p.y, w, h);
        r.left >= area.left && r.top >= area.top && r.right <= area.right && r.bottom <= area.bottom && !others.iter().any(|o| meet(&r, o))
    })
    .min_by_key(|p| (p.x - me.left).pow(2) + (p.y - me.top).pow(2))
}
#[test]
fn widgets_make_way() {
    let (area, me) = (rect(0, 0, 1000, 800), rect(100, 100, 200, 200));
    assert!(free(me, &[rect(300, 100, 200, 200)], area, 20).is_none(), "side by side is fine");
    let p = free(me, &[rect(250, 90, 200, 200)], area, 20).unwrap();
    assert_eq!((p.x, p.y), (30, 100));
    let p = free(me, &[rect(150, 90, 200, 200), rect(100, 310, 200, 200)], area, 20).unwrap();
    assert!(!meet(&rect(p.x, p.y, 200, 200), &rect(150, 90, 200, 200)) && p.x >= 0);
    assert!(free(me, &[area], area, 20).is_none(), "no room");
}

struct App {
    widgets: Vec<Widget>,
    bar: Bar,
    data: Data,
    frame: Arc<Frame>,
    strip: Arc<Frame>, // what lies behind the taskbar, windows included
    frosted: bool,
    bare: bool, // nothing but the wallpaper, until the next start
    cpu: (u64, u64, f32),
    weather: Sender<Place>,
    media: Sender<MediaKey>,
}
fn settings_path() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("LiquidGlass\\widgets.txt")
}
impl App {
    fn new(weather: Sender<Place>, media: Sender<MediaKey>) -> Self {
        let scale = unsafe { GetDpiForSystem() } as f32 / 96.;
        let mut area: RECT = unsafe { zeroed() };
        unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0) };
        let widgets = ALL.map(|(kind, key, col, row, size)| {
            // 120 px on the right stay free for a column of desktop icons.
            let x = area.right as f32 - (WIDE + 120. + MARGIN - col * (SMALL + GAP)) * scale;
            let y = area.top as f32 + (24. - MARGIN + row * (SMALL + GAP)) * scale;
            Widget {
                kind,
                key,
                size,
                hwnd: null_mut(),
                pos: POINT { x: x as _, y: y as _ },
                dy: 0,
                on: true,
                scale,
                lens: Lens::new(size, SMALL, MARGIN, scale, RADIUS),
                layer: vec![],
                back: vec![],
                soft: vec![],
                out: None,
                adapt: false,
                inked: false,
            }
        });
        Self {
            widgets: widgets.into(),
            bar: Bar::new(),
            data: Data::default(),
            frame: Arc::new(Frame::default()),
            strip: Arc::new(Frame::default()),
            frosted: false,
            bare: false,
            cpu: (0, 0, 0.),
            weather,
            media,
        }
    }
    fn load(&mut self) {
        for line in fs::read_to_string(settings_path()).unwrap_or_default().lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f[..] {
                ["frosted", v] => self.frosted = v == "1",
                ["taskbar", v] => self.bar.on = v == "1",
                ["city", name, lat, lon] => {
                    if let (Ok(lat), Ok(lon)) = (lat.parse(), lon.parse()) {
                        self.data.place = Some(Place { name: name.into(), at: Some((lat, lon)) });
                    }
                }
                [key, v] => self.bar.centre.load(key, v),
                [key, x, y, on] => {
                    if let (Some(w), Ok(x), Ok(y)) =
                        (self.widgets.iter_mut().find(|w| w.key == key), x.parse(), y.parse())
                    {
                        w.pos = POINT { x, y };
                        w.on = on == "1";
                    }
                }
                _ => (),
            }
        }
        if !self.widgets.iter().any(|w| w.on) {
            self.widgets[0].on = true;
        }
    }
    fn save(&self) {
        let mut s = format!("frosted\t{}\ntaskbar\t{}\n", self.frosted as u8, self.bar.on as u8);
        s += &self.bar.centre.save();
        for w in &self.widgets {
            s += &format!("{}\t{}\t{}\t{}\n", w.key, w.pos.x, w.pos.y, w.on as u8);
        }
        if let Some(Place { name, at: Some((lat, lon)) }) = &self.data.place {
            s += &format!("city\t{name}\t{lat}\t{lon}\n");
        }
        let path = settings_path();
        let _ = fs::create_dir_all(path.parent().unwrap());
        let _ = fs::write(path, s);
    }
    /// Keeps windows alive across Explorer restarts, DPI and monitor changes.
    unsafe fn ensure(&mut self) {
        let host = desktop().0;
        if host.is_null() {
            return;
        }
        let (mut moved, bare) = (false, self.bare);
        for w in self.widgets.iter_mut() {
            if w.hwnd.is_null() || IsWindow(w.hwnd) == 0 {
                moved = true;
                // Owned by the desktop: above the icons, below every app, survives Win+D.
                w.hwnd = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    CLASS,
                    wide(w.kind.title()).as_ptr(),
                    WS_POPUP,
                    w.pos.x,
                    w.pos.y,
                    w.lens.w,
                    w.lens.h,
                    host,
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                w.back.clear();
                SetWindowPos(w.hwnd, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                ShowWindow(w.hwnd, if w.on && !bare { SW_SHOWNOACTIVATE } else { SW_HIDE });
            } else if GetWindow(w.hwnd, GW_OWNER) != host {
                SetWindowLongPtrW(w.hwnd, GWLP_HWNDPARENT, host as _);
            }
            let b = w.body();
            if MonitorFromRect(&b, MONITOR_DEFAULTTONULL).is_null() {
                moved = true;
                let mut info = MONITORINFO { cbSize: 40, ..zeroed() };
                GetMonitorInfoW(MonitorFromRect(&b, MONITOR_DEFAULTTONEAREST), &mut info);
                let a = info.rcWork;
                w.pos.x = w.pos.x.clamp(a.left, (a.right - w.lens.w).max(a.left));
                w.pos.y = w.pos.y.clamp(a.top, (a.bottom - w.lens.h).max(a.top));
                w.back.clear();
            }
            let scale = GetDpiForWindow(w.hwnd) as f32 / 96.;
            if scale > 0. && scale != w.scale {
                moved = true;
                w.rescale(scale);
                w.repaint(&self.data);
            }
        }
        if moved {
            self.part();
        }
        SHARED.lock().unwrap().windows = self.widgets.iter().map(|w| w.hwnd as isize).collect();
    }
    fn tick(&mut self) {
        unsafe {
            self.ensure();
        }
        let fg = unsafe { GetForegroundWindow() };
        let front = self.widgets.iter().find(|w| w.hwnd == fg).map(|w| w.kind);
        if front != Some(Weather) {
            self.data.editing = None;
        }
        self.data.stats = Stats::read(&mut self.cpu);
        self.data.now = unsafe {
            let mut t = zeroed();
            GetLocalTime(&mut t);
            t
        };
        let now = tasks::seconds(&self.data.now);
        let left = front != Some(Tasks) && self.data.tasks.leave(now);
        let (due, changed) = self.data.tasks.tick(now);
        if left || changed {
            self.data.tasks.save();
        }
        for text in due {
            tasks::notify(text, tr("It is time", "Пора").into(), true);
        }
        self.redraw(|_| true);
    }
    /// Many times a second, for the timer to be on time.
    fn beat(&mut self) {
        let (old, over) = self.data.timer.beat(Instant::now());
        if let Some(n) = over {
            tasks::notify(tr("Time is up", "Время вышло").into(), format!("{} {n} {}", tr("Timer:", "Таймер:"), tr("min", "мин")), false);
        }
        if old {
            self.redraw(|k| k == Timer);
        }
    }
    fn redraw(&mut self, which: impl Fn(Kind) -> bool) {
        for w in self.widgets.iter_mut().filter(|w| w.on && which(w.kind)) {
            let old = std::mem::take(&mut w.layer);
            w.repaint(&self.data);
            let changed = old != w.layer;
            w.draw(&self.frame, self.frosted, changed);
        }
    }
    /// Magnetic alignment to the other widgets when a drag ends.
    fn snap(&mut self, i: usize) {
        let me = self.widgets[i].body();
        let gap = (GAP * self.widgets[i].scale) as i32;
        let (mut dx, mut dy) = (gap, gap);
        for o in self.widgets.iter().enumerate().filter(|(j, w)| *j != i && w.on) {
            let b = o.1.body();
            for d in [b.left - me.left, b.right - me.right, b.right + gap - me.left, b.left - gap - me.right] {
                if d.abs() < dx.abs() { dx = d }
            }
            for d in [b.top - me.top, b.bottom - me.bottom, b.bottom + gap - me.top, b.top - gap - me.bottom] {
                if d.abs() < dy.abs() { dy = d }
            }
        }
        let w = &mut self.widgets[i];
        if dx != gap { w.pos.x += dx }
        if dy != gap { w.pos.y += dy }
        self.place(i);
        self.widgets[i].draw(&self.frame, self.frosted, true);
        self.save();
    }
    /// The other widgets on the desktop.
    fn others(&self, i: usize) -> Vec<RECT> {
        self.widgets.iter().enumerate().filter(|(j, w)| *j != i && w.on).map(|(_, w)| w.body()).collect()
    }
    /// Moves a widget that lies on another one to the nearest free place.
    fn place(&mut self, i: usize) {
        let (me, gap) = (self.widgets[i].body(), (GAP * self.widgets[i].scale) as i32);
        let mut info = MONITORINFO { cbSize: 40, ..unsafe { zeroed() } };
        unsafe { GetMonitorInfoW(MonitorFromRect(&me, MONITOR_DEFAULTTONEAREST), &mut info) };
        if let Some(p) = free(me, &self.others(i), info.rcWork, gap) {
            let w = &mut self.widgets[i];
            w.pos = POINT { x: w.pos.x + p.x - me.left, y: w.pos.y + p.y - me.top };
            w.back.clear();
        }
    }
    /// No widget may hide another; the one that lies on the most of them goes first.
    fn part(&mut self) {
        for _ in 0..self.widgets.len() {
            let on = |i: usize| self.others(i).iter().filter(|o| meet(&self.widgets[i].body(), o)).count();
            let worst = (0..self.widgets.len()).filter(|&i| self.widgets[i].on).max_by_key(|&i| on(i));
            let Some(i) = worst.filter(|&i| on(i) > 0) else { return };
            self.place(i);
        }
    }
    fn click(&mut self, i: usize, at: POINT) {
        let w = &self.widgets[i];
        let x = (at.x - w.body().left) as f32 / w.scale;
        let y = (at.y - w.body().top) as f32 / w.scale;
        match w.kind {
            Media if y > 100. => {
                let key = match x {
                    x if (164. ..212.).contains(&x) => MediaKey::Previous,
                    x if (212. ..262.).contains(&x) => MediaKey::Toggle,
                    x if (262. ..312.).contains(&x) => MediaKey::Next,
                    _ => return,
                };
                let _ = self.media.send(key);
            }
            Weather => self.edit_city(),
            Tasks => {
                if self.data.tasks.press(x, y, tasks::seconds(&self.data.now)) {
                    self.data.tasks.save();
                }
                if self.data.tasks.draft.is_none() {
                    return self.redraw(|k| k == Tasks);
                }
                self.focus(Tasks);
            }
            Timer if y > 108. => {
                self.data.timer.press((x / SMALL * 3.) as usize, Instant::now());
                self.redraw(|k| k == Timer);
            }
            _ => (),
        }
    }
    fn wheel(&mut self, i: usize, up: bool) {
        match self.widgets[i].kind {
            Tasks => self.data.tasks.scroll(if up { 1 } else { -1 }),
            Timer => self.data.timer.step(up),
            _ => return,
        }
        self.redraw(|k| matches!(k, Tasks | Timer));
    }
    /// Everything off the wallpaper, or back.
    fn clear(&mut self) {
        self.bare = !self.bare;
        self.bar.send(self.bare);
        let how = if self.bare { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW };
        for w in self.widgets.iter().filter(|w| w.on) {
            unsafe { SetWindowPos(w.hwnd, null_mut(), 0, 0, 0, 0, how | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
        }
    }
    /// Shows a widget and gives it the keyboard.
    fn focus(&mut self, kind: Kind) {
        if self.bare {
            self.clear();
        }
        let i = self.widgets.iter().position(|w| w.kind == kind).unwrap();
        self.widgets[i].on = true;
        self.place(i);
        let w = &mut self.widgets[i];
        unsafe {
            ShowWindow(w.hwnd, SW_SHOWNOACTIVATE);
            SetForegroundWindow(w.hwnd);
            SetFocus(w.hwnd);
        }
        self.redraw(|k| k == kind);
    }
    fn edit_city(&mut self) {
        self.data.editing = Some(String::new());
        self.focus(Weather);
    }
    fn typed(&mut self, i: usize, ch: u32) {
        if self.widgets[i].kind == Tasks {
            let now = tasks::seconds(&self.data.now);
            // 22: Ctrl+V
            if if ch == 22 { self.data.tasks.paste(&unsafe { control::pasted() }, now) } else { self.data.tasks.typed(ch, now) } {
                self.data.tasks.save();
            }
            return self.redraw(|k| k == Tasks);
        }
        let Some(text) = &mut self.data.editing else { return };
        match ch {
            8 => {
                text.pop();
            }
            13 => {
                let name = text.trim().to_string();
                self.data.editing = None;
                if !name.is_empty() {
                    self.data.weather = None;
                    self.data.weather_error = false;
                    let place = Place { name, at: None };
                    self.data.place = Some(place.clone());
                    let _ = self.weather.send(place);
                }
            }
            27 => self.data.editing = None,
            _ => {
                if let Some(c) = char::from_u32(ch).filter(|c| !c.is_control()) {
                    if text.chars().count() < 60 {
                        text.push(c)
                    }
                }
            }
        }
        self.redraw(|k| k == Weather);
    }
    unsafe fn menu(&mut self, hwnd: HWND, at: POINT) {
        const FROSTED: usize = 10;
        const AUTOSTART: usize = 11;
        const CITY: usize = 12;
        const QUIT: usize = 13;
        const TASKBAR: usize = 14;
        const CENTRE: usize = 15;
        const HOUR: usize = 16;
        const MORNING: usize = 17;
        const DELETE: usize = 18;
        const AWAY: usize = 19;
        const BARE: usize = 20;
        let m = CreatePopupMenu();
        let add = |id: usize, text: &str, on: bool| {
            AppendMenuW(m, if on { MF_CHECKED } else { 0 }, id, wide(text).as_ptr());
        };
        let over = self.widgets.iter().find(|w| w.hwnd == hwnd && w.kind == Tasks);
        let task = over.and_then(|w| self.data.tasks.at((at.y - w.body().top) as f32 / w.scale));
        if let Some(i) = task {
            if self.data.tasks.list[i].days == 0 {
                add(HOUR, tr("Remind in an hour", "Напомнить через час"), false);
                add(MORNING, tr("Remind tomorrow at 9:00", "Напомнить завтра в 9:00"), false);
            }
            add(DELETE, tr("Delete task", "Удалить задачу"), false);
            AppendMenuW(m, MF_SEPARATOR, 0, null());
        }
        for (i, w) in self.widgets.iter().enumerate() {
            add(i + 1, w.kind.title(), w.on);
        }
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        add(TASKBAR, Taskbar.title(), self.bar.on);
        if self.bar.on {
            add(AWAY, tr("Hide the dock\tWin+Shift+D", "Скрыть док\tWin+Shift+D"), self.bar.away);
        }
        add(BARE, tr("Only the wallpaper\tWin+Shift+H", "Только обои\tWin+Shift+H"), self.bare);
        add(FROSTED, tr("Frosted glass", "Матовое стекло"), self.frosted);
        add(AUTOSTART, tr("Start with Windows", "Запускать вместе с Windows"), autostart());
        add(CENTRE, tr("Settings…", "Настройки…"), false);
        add(CITY, tr("Weather city…", "Город для погоды…"), false);
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        add(QUIT, tr("Quit widgets", "Закрыть виджеты"), false);
        SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, 0, hwnd, null()) as usize;
        DestroyMenu(m);
        match id {
            1..=9 => {
                // The menu lives on the widgets, so the last one has to stay.
                if !self.widgets[id - 1].on || self.widgets.iter().filter(|w| w.on).count() > 1 {
                    let w = &mut self.widgets[id - 1];
                    w.on = !w.on;
                    w.back.clear();
                    ShowWindow(w.hwnd, if w.on && !self.bare { SW_SHOWNOACTIVATE } else { SW_HIDE });
                    self.place(id - 1);
                }
            }
            AWAY => self.bar.send(!self.bar.away),
            BARE => self.clear(),
            HOUR | MORNING | DELETE => {
                let (now, day) = (tasks::seconds(&self.data.now), 86400);
                let (t, i) = (&mut self.data.tasks, task.unwrap());
                match id {
                    HOUR => t.postpone(i, now + 3600),
                    MORNING => t.postpone(i, now - now % day + day + 9 * 3600),
                    _ => t.remove(i),
                }
                t.save();
                self.redraw(|k| k == Tasks);
            }
            FROSTED => {
                self.frosted = !self.frosted;
                self.widgets.iter_mut().for_each(|w| w.back.clear());
                self.bar.draw(&self.strip, self.frosted, true);
            }
            TASKBAR => {
                self.bar.on = !self.bar.on;
                if !self.bar.on {
                    self.bar.restore();
                }
            }
            AUTOSTART => set_autostart(!autostart()),
            CITY => return self.edit_city(),
            CENTRE => {
                if !self.bar.centre.sheet.open {
                    self.bar.control(Page::Custom);
                }
                return self.bar.centre.show(Page::Custom);
            }
            QUIT => PostQuitMessage(0),
            _ => return,
        }
        self.save();
        self.tick();
    }
}

const RUN: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: *const u16 = w!("LiquidGlassWidgets");
fn listed() -> bool {
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN, RUN_NAME, RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut()) == 0
    }
}
/// The programs of the list above start half a minute after the desktop, one by one. A task
/// starts at once.
fn scheduled(args: &[&str]) -> bool {
    const NO_WINDOW: u32 = 0x08000000;
    let tool = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join("System32\\schtasks.exe");
    Command::new(tool).args(args).args(["/tn", RUN_TASK]).creation_flags(NO_WINDOW).output().is_ok_and(|o| o.status.success())
}
const RUN_TASK: &str = "Liquid Widgets";
fn task_xml(exe: &str, user: &str) -> String {
    let (exe, user) = (tasks::xml(exe), tasks::xml(user));
    // By default a task waits for the charger, stops after three days and gets little of the processor.
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?><Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\
         <Triggers><LogonTrigger><UserId>{user}</UserId></LogonTrigger></Triggers>\
         <Principals><Principal id=\"Author\"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\
         <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\
         <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>4</Priority></Settings>\
         <Actions Context=\"Author\"><Exec><Command>{exe}</Command></Exec></Actions></Task>"
    )
}
fn schedule() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let of = |k| std::env::var(k).unwrap_or_default();
    let text = task_xml(&exe.to_string_lossy(), &format!("{}\\{}", of("USERDOMAIN"), of("USERNAME")));
    let file = settings_path().with_file_name("autostart.xml");
    let bytes: Vec<u8> = [0xfeff].into_iter().chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    let ok = fs::write(&file, bytes).is_ok() && scheduled(&["/create", "/f", "/xml", &file.to_string_lossy()]);
    let _ = fs::remove_file(file);
    ok
}
fn autostart() -> bool {
    listed() || scheduled(&["/query"])
}
fn set_autostart(on: bool) {
    let task = on && schedule();
    if !on {
        scheduled(&["/delete", "/f"]);
    }
    unsafe {
        if on && !task {
            let Ok(exe) = std::env::current_exe() else { return };
            let v = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN, RUN_NAME, REG_SZ, v.as_ptr().cast(), v.len() as u32 * 2);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, RUN_NAME);
        }
    }
}

/// Draws a scene for the README into preview.png: widgets, start, control, settings, music or volume.
unsafe fn preview(scene: &str, pale: bool) {
    PREVIEW.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    let (w, h, s) = (1920, 1080, 1.5);
    let mut f = Frame { px: demo(w, h, pale), w, h, x: 0, y: 0 };
    let (tx, _rx) = channel();
    let (mx, _mrx) = channel();
    let mut app = App::new(tx, mx);
    app.data = Data::sample();
    if scene == "volume" {
        app.bar.loud += Duration::from_secs(60);
        app.bar.centre.now.volume = Some((0.72, false));
    }
    let programs = shell::usual();
    let mut parts = app.bar.preview(&f, s, &programs);
    let bottom = h - (82. * s) as i32;
    match scene {
        "start" => {
            SHARED.lock().unwrap().apps = Arc::new(programs);
            parts.push(app.bar.panel.preview(&f, bottom, s, ""));
        }
        "music" => {
            let corner = POINT { x: app.bar.over_music(s), y: bottom };
            parts.push(app.bar.player.preview(&f, corner, s));
        }
        "control" | "settings" => {
            let corner = POINT { x: w - (8. * s) as i32, y: bottom };
            parts.push(app.bar.centre.preview(&f, corner, s, if scene == "settings" { Page::Custom } else { Page::Main }));
            parts.extend([0, 1].map(|side| app.bar.centre.preview_level(&f, side, s)));
        }
        "wifi" | "bluetooth" | "tray" | "language" | "calendar" | "notifications" => {
            let page = match scene {
                "wifi" => Page::Wifi,
                "bluetooth" => Page::Blue,
                "tray" => Page::Tray,
                "language" => Page::Lang,
                "calendar" => Page::Date,
                _ => Page::News,
            };
            parts.push(app.bar.centre.preview(&f, POINT { x: w - (8. * s) as i32, y: bottom }, s, page));
        }
        _ => {
            // In two lines, in the middle.
            let start = |all: &[(Kind, &str, f32, f32, f32)]| (w as f32 / s - all.iter().map(|a| a.4 + GAP).sum::<f32>() + GAP) / 2.;
            let mut x = start(&ALL[..5]);
            for (i, wd) in app.widgets.iter_mut().enumerate() {
                if i == 5 {
                    x = start(&ALL[5..]);
                }
                wd.rescale(s);
                let y = h as f32 * 0.27 + (i / 5) as f32 * (SMALL + GAP) * s;
                wd.pos = POINT { x: ((x - MARGIN) * s) as _, y: (y - (SMALL / 2. + MARGIN) * s) as _ };
                x += wd.size + GAP;
                wd.repaint(&app.data);
                let pos = wd.pos;
                let c = wd.compose(&f, false, true).unwrap();
                parts.push((pos, c.w, c.pixels().to_vec()));
            }
        }
    }
    for (pos, pw, px) in parts {
        for (i, p) in px.into_iter().enumerate() {
            let (x, y) = (pos.x + i as i32 % pw, pos.y + i as i32 / pw);
            if x >= 0 && y >= 0 && x < w && y < h {
                let at = &mut f.px[(y * w + x) as usize];
                *at = lens::over(p, *at);
            }
        }
    }
    paint::save_png("preview.png", &mut f.px, w, h);
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as _,
        WM_SETCURSOR if start::FIELD.load(std::sync::atomic::Ordering::Relaxed) && GetForegroundWindow() == h => {
            SetCursor(LoadCursorW(null_mut(), IDC_IBEAM));
            1
        }
        _ => DefWindowProcW(h, msg, w, l),
    }
}
fn main() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mut token = 0;
        let input = GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() };
        GdiplusStartup(&mut token, &input, null_mut());
        match std::env::args().nth(1).as_deref() {
            Some("--preview") => {
                let mut rest = std::env::args().skip(2);
                return preview(&rest.next().unwrap_or_default(), rest.next().is_some());
            }
            Some("--guard") => {
                let pid = std::env::args().nth(2).and_then(|p| p.parse().ok());
                return bar::guard(pid.unwrap_or(0));
            }
            _ => (),
        }
        if !FindWindowW(CLASS, null()).is_null() {
            return;
        }
        // Without a console nobody would see why it ended.
        std::panic::set_hook(Box::new(|why| {
            let _ = fs::write(settings_path().with_file_name("crash.txt"), why.to_string());
        }));
        RegisterClassW(&WNDCLASSW {
            hInstance: GetModuleHandleW(null()),
            lpszClassName: CLASS,
            lpfnWndProc: Some(proc),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..zeroed()
        });
        let mut msg: MSG = zeroed();
        PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE); // create the queue for workers
        let ui = GetCurrentThreadId();
        let (weather, places) = channel();
        let (media, keys) = channel();
        let mut app = App::new(weather, media);
        app.bar.centre.keys = Some(app.media.clone());
        app.bar.player.keys = Some(app.media.clone());
        app.load();
        app.data.tasks = tasks::Tasks::load();
        if let Ok(exe) = std::env::current_exe() {
            let _ = Command::new(exe).args(["--guard", &std::process::id().to_string()]).spawn();
        }
        if let Some(p) = &app.data.place {
            let _ = app.weather.send(p.clone());
        }
        if let Some(f) = capture() {
            app.frame = Arc::new(f);
            app.strip = app.frame.clone();
        }
        app.tick();
        thread::spawn(move || watch_wallpaper(ui));
        thread::spawn(shell::watch_shell);
        if let Some(orders) = app.bar.centre.orders.take() {
            thread::spawn(|| control::watch(orders));
        }
        if let Some(asks) = app.bar.centre.asks.take() {
            thread::spawn(|| lists::watch(asks));
        }
        thread::spawn(shell::watch_installed);
        if listed() {
            thread::spawn(|| set_autostart(true)); // an older version left it there
        }
        thread::spawn(move || start::watch_keys(ui));
        thread::spawn(move || watch_weather(ui, places));
        thread::spawn(move || watch_media(ui, keys));
        thread::spawn(music::listen);
        thread::spawn(music::watch_words);
        SetTimer(null_mut(), 0, 1000, None);
        let follow = SetTimer(null_mut(), 0, 15, None);
        const HIDE_DOCK: WPARAM = 1;
        const HIDE_ALL: WPARAM = 2;
        for (id, key) in [(HIDE_DOCK, VK_D), (HIDE_ALL, VK_H)] {
            RegisterHotKey(null_mut(), id as i32, MOD_WIN | MOD_SHIFT | MOD_NOREPEAT, key as u32);
        }

        // widget, cursor at press, window position at press, moved
        let mut drag: Option<(usize, POINT, POINT, bool)> = None;
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let hit = app.widgets.iter().position(|w| w.hwnd == msg.hwnd && !msg.hwnd.is_null());
            if app.bar.pressed(&msg) {
                if std::mem::take(&mut app.bar.centre.changed) {
                    app.save();
                }
                continue;
            }
            match (msg.message, hit) {
                (WM_TIMER, None) if msg.wParam == follow => {
                    app.beat();
                    app.bar.follow(&mut app.strip, app.frosted)
                }
                (WM_TIMER, None) => app.tick(),
                (NEW_FRAME, None) => {
                    // Posted messages go before the mouse, so never let them pile up.
                    while PeekMessageW(&mut msg, null_mut(), NEW_FRAME, NEW_FRAME, PM_REMOVE) != 0 {}
                    let mut s = SHARED.lock().unwrap();
                    let seen = s.seen.clone();
                    if let Some(f) = s.frame.take() {
                        app.frame = f;
                    }
                    if let Some(f) = s.strip.take() {
                        app.strip = f;
                    }
                    drop(s);
                    for (w, _) in app.widgets.iter_mut().zip(&seen).filter(|(_, &on)| on) {
                        w.draw(&app.frame, app.frosted, false);
                    }
                    app.bar.live(&app.strip);
                    if app.bar.on {
                        app.bar.draw(&app.strip, app.frosted, false);
                    }
                }
                (WM_HOTKEY, None) if msg.wParam == HIDE_DOCK => app.bar.send(!app.bar.away),
                (WM_HOTKEY, None) if msg.wParam == HIDE_ALL => app.clear(),
                (OPEN_START, None) if app.bar.on => app.bar.start(),
                (OPEN_CENTRE, None) => app.bar.control(Page::Main),
                (OPEN_BLUE, None) => app.bar.control(Page::Blue),
                (NEXT_LANG, None) if app.bar.on => app.bar.speak(),
                (LEVEL, None) => app.bar.centre.key(msg.wParam as i32),
                (NEW_DATA, None) => {
                    let mut s = SHARED.lock().unwrap();
                    app.data.media = s.media.clone();
                    let place = s.place.take();
                    let news = s.weather.take();
                    drop(s);
                    if let Some(news) = news {
                        app.data.weather_error = news.is_none();
                        if news.is_some() {
                            app.data.weather = news;
                        }
                    }
                    if place.is_some() {
                        app.data.place = place;
                        app.save();
                    }
                    app.redraw(|k| matches!(k, Media | Weather));
                }
                (WM_LBUTTONDOWN, Some(i)) => {
                    SetCapture(msg.hwnd);
                    drag = Some((i, msg.pt, app.widgets[i].pos, false));
                }
                (WM_MOUSEMOVE, Some(_)) => {
                    if let Some((i, from, start, moved)) = &mut drag {
                        let (dx, dy) = (msg.pt.x - from.x, msg.pt.y - from.y);
                        *moved |= dx.abs().max(dy.abs()) > 4;
                        if *moved {
                            let w = &mut app.widgets[*i];
                            w.pos = POINT { x: start.x + dx, y: start.y + dy };
                            w.draw(&app.frame, app.frosted, true);
                        }
                    }
                }
                (WM_LBUTTONUP, Some(_)) => {
                    ReleaseCapture();
                    match drag.take() {
                        Some((i, _, _, true)) => app.snap(i),
                        Some((i, _, _, false)) => app.click(i, msg.pt),
                        None => (),
                    }
                }
                (WM_RBUTTONUP, _) if hit.is_some() || app.bar.owns(msg.hwnd) => app.menu(msg.hwnd, msg.pt),
                (WM_MOUSEWHEEL, Some(i)) => app.wheel(i, (msg.wParam >> 16) as i16 > 0),
                (WM_KEYDOWN, Some(i)) if app.widgets[i].kind == Tasks && app.data.tasks.key(msg.wParam as u16) => app.redraw(|k| k == Tasks),
                (WM_CHAR, Some(i)) => app.typed(i, msg.wParam as u32),
                _ => {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        if app.bar.on {
            app.bar.restore();
        }
        app.bar.centre.restore();
        app.save();
    }
}
