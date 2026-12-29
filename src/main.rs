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
mod paint;
mod sheet;
mod shell;
mod sources;
mod start;
use glass::{blur, demo, Canvas};
use bar::Bar;
use lens::{Lens, RADIUS};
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
    Taskbar,
}
use Kind::*;
// kind, settings key, column, row, width
const ALL: [(Kind, &str, f32, f32, f32); 5] = [
    (Clock, "clock", 0., 0., SMALL),
    (Weather, "weather", 1., 0., SMALL),
    (Media, "media", 0., 1., WIDE),
    (Calendar, "calendar", 0., 2., SMALL),
    (System, "system", 1., 2., SMALL),
];
impl Kind {
    fn title(self) -> &'static str {
        match self {
            Clock => tr("Clock", "Часы"),
            Weather => tr("Weather", "Погода"),
            Media => tr("Now Playing", "Сейчас играет"),
            Calendar => tr("Calendar", "Календарь"),
            System => tr("System", "Система"),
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
        let src = self.soft.clone();
        Some(self.cast(src))
    }
    /// The glass over src, with the layer on it.
    fn cast(&mut self, mut src: Vec<u32>) -> &mut Canvas {
        let l = &self.lens;
        let out = self.out.get_or_insert_with(|| {
            let mut c = unsafe { Canvas::new(l.w, l.h) };
            for (p, &a) in c.pixels().iter_mut().zip(&l.shadow) {
                *p = (a as u32) << 24;
            }
            c
        });
        l.shade(&mut src, &self.layer, out.pixels());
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

struct App {
    widgets: Vec<Widget>,
    bar: Bar,
    data: Data,
    frame: Arc<Frame>,
    strip: Arc<Frame>, // what lies behind the taskbar, windows included
    frosted: bool,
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
        for w in self.widgets.iter_mut() {
            if w.hwnd.is_null() || IsWindow(w.hwnd) == 0 {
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
                ShowWindow(w.hwnd, if w.on { SW_SHOWNOACTIVATE } else { SW_HIDE });
            } else if GetWindow(w.hwnd, GW_OWNER) != host {
                SetWindowLongPtrW(w.hwnd, GWLP_HWNDPARENT, host as _);
            }
            let b = w.body();
            if MonitorFromRect(&b, MONITOR_DEFAULTTONULL).is_null() {
                let mut info = MONITORINFO { cbSize: 40, ..zeroed() };
                GetMonitorInfoW(MonitorFromRect(&b, MONITOR_DEFAULTTONEAREST), &mut info);
                let a = info.rcWork;
                w.pos.x = w.pos.x.clamp(a.left, (a.right - w.lens.w).max(a.left));
                w.pos.y = w.pos.y.clamp(a.top, (a.bottom - w.lens.h).max(a.top));
                w.back.clear();
            }
            let scale = GetDpiForWindow(w.hwnd) as f32 / 96.;
            if scale > 0. && scale != w.scale {
                w.rescale(scale);
                w.repaint(&self.data);
            }
        }
        SHARED.lock().unwrap().windows = self.widgets.iter().map(|w| w.hwnd as isize).collect();
    }
    fn tick(&mut self) {
        unsafe {
            self.ensure();
            if self.data.editing.is_some() {
                let fg = GetForegroundWindow();
                if !self.widgets.iter().any(|w| w.hwnd == fg) {
                    self.data.editing = None;
                }
            }
        }
        self.data.stats = Stats::read(&mut self.cpu);
        self.data.now = unsafe {
            let mut t = zeroed();
            GetLocalTime(&mut t);
            t
        };
        self.redraw(|_| true);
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
        w.draw(&self.frame, self.frosted, true);
        self.save();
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
            _ => (),
        }
    }
    fn edit_city(&mut self) {
        let w = self.widgets.iter_mut().find(|w| w.kind == Weather).unwrap();
        w.on = true;
        unsafe {
            ShowWindow(w.hwnd, SW_SHOWNOACTIVATE);
            SetForegroundWindow(w.hwnd);
            SetFocus(w.hwnd);
        }
        self.data.editing = Some(String::new());
        self.redraw(|k| k == Weather);
    }
    fn typed(&mut self, ch: u32) {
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
        let m = CreatePopupMenu();
        let add = |id: usize, text: &str, on: bool| {
            AppendMenuW(m, if on { MF_CHECKED } else { 0 }, id, wide(text).as_ptr());
        };
        for (i, w) in self.widgets.iter().enumerate() {
            add(i + 1, w.kind.title(), w.on);
        }
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        add(TASKBAR, Taskbar.title(), self.bar.on);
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
            1..=5 => {
                // The menu lives on the widgets, so the last one has to stay.
                if !self.widgets[id - 1].on || self.widgets.iter().filter(|w| w.on).count() > 1 {
                    let w = &mut self.widgets[id - 1];
                    w.on = !w.on;
                    w.back.clear();
                    ShowWindow(w.hwnd, if w.on { SW_SHOWNOACTIVATE } else { SW_HIDE });
                }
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
                    self.bar.control();
                }
                return self.bar.centre.show(true);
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
fn autostart() -> bool {
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN, RUN_NAME, RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut()) == 0
    }
}
fn set_autostart(on: bool) {
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let v = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN, RUN_NAME, REG_SZ, v.as_ptr().cast(), v.len() as u32 * 2);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, RUN_NAME);
        }
    }
}

/// Draws a scene for the README into preview.png: widgets, start, control or settings.
unsafe fn preview(scene: &str, pale: bool) {
    PREVIEW.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    let (w, h, s) = (1920, 1080, 1.5);
    let mut f = Frame { px: demo(w, h, pale), w, h, x: 0, y: 0 };
    let (tx, _rx) = channel();
    let (mx, _mrx) = channel();
    let mut app = App::new(tx, mx);
    app.data = Data::sample();
    let programs = shell::usual();
    let mut parts = app.bar.preview(&f, s, &programs);
    let bottom = h - (82. * s) as i32;
    match scene {
        "start" => {
            SHARED.lock().unwrap().apps = Arc::new(programs);
            parts.push(app.bar.panel.preview(&f, bottom, s, ""));
        }
        "control" | "settings" => {
            let corner = POINT { x: w - (8. * s) as i32, y: bottom };
            parts.push(app.bar.centre.preview(&f, corner, s, scene == "settings"));
            parts.extend([0, 1].map(|side| app.bar.centre.preview_level(&f, side, s)));
        }
        _ => {
            // All in one line, in the middle.
            let mut x = (w as f32 / s - ALL.iter().map(|a| a.4 + GAP).sum::<f32>() + GAP) / 2.;
            for wd in &mut app.widgets {
                wd.rescale(s);
                wd.pos = POINT { x: ((x - MARGIN) * s) as _, y: (h as f32 * 0.4 - (SMALL / 2. + MARGIN) * s) as _ };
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
        app.load();
        if let Ok(exe) = std::env::current_exe() {
            let _ = Command::new(exe).args(["--guard", &std::process::id().to_string()]).spawn();
        }
        if let Some(p) = &app.data.place {
            let _ = app.weather.send(p.clone());
        }
        if let Some(f) = capture(&mut None) {
            app.frame = Arc::new(f);
            app.strip = app.frame.clone();
        }
        app.tick();
        thread::spawn(move || watch_wallpaper(ui));
        thread::spawn(shell::watch_shell);
        if let Some(orders) = app.bar.centre.orders.take() {
            thread::spawn(|| control::watch(orders));
        }
        thread::spawn(shell::watch_installed);
        thread::spawn(move || start::watch_keys(ui));
        thread::spawn(move || watch_weather(ui, places));
        thread::spawn(move || watch_media(ui, keys));
        SetTimer(null_mut(), 0, 1000, None);
        let follow = SetTimer(null_mut(), 0, 15, None);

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
                (WM_TIMER, None) if msg.wParam == follow => app.bar.follow(&mut app.strip, app.frosted),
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
                (OPEN_START, None) if app.bar.on => app.bar.start(),
                (OPEN_CENTRE, None) => app.bar.control(),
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
                (WM_CHAR, Some(_)) => app.typed(msg.wParam as u32),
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
