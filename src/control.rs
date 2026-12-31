//! The control center, the slider that shows volume and brightness, and the settings of both.
use super::*;
use lists::{Ask, Click, Page, Row};
use std::{
    mem::discriminant,
    sync::{atomic::Ordering::Relaxed, mpsc::RecvTimeoutError},
};
use windows::{
    core::{Interface, Result as Win},
    Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState},
    Networking::Connectivity::NetworkInformation,
    Win32::{
        Media::Audio::{Endpoints::IAudioEndpointVolume, *},
        System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
    },
};
use windows_sys::Win32::{
    Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
    System::IO::DeviceIoControl,
};

// ---------- settings ----------
pub struct Setting {
    key: &'static str,
    pub name: (&'static str, &'static str),
    pub choices: &'static [(&'static str, &'static str)], // none: a switch
    first: u8,
}
const fn setting(key: &'static str, en: &'static str, ru: &'static str, choices: &'static [(&'static str, &'static str)], first: u8) -> Setting {
    Setting { key, name: (en, ru), choices, first }
}
pub const SETTINGS: [Setting; 12] = [
    setting("clock", "Time always on screen", "Время всегда на экране", &[], 1),
    setting("clock-place", "Its corner", "Где показывать", &[("↖", "↖"), ("↑", "↑"), ("↗", "↗"), ("↙", "↙"), ("↘", "↘")], 4),
    setting("level", "Volume and brightness slider", "Ползунок громкости и яркости", &[], 1),
    setting("level-side", "Its place", "Место на экране", &[("Left", "Слева"), ("Top", "Сверху"), ("Right", "Справа")], 0),
    setting("level-stay", "Stays for", "Показывать", &[("1 s", "1 с"), ("2 s", "2 с"), ("3 s", "3 с")], 1),
    setting("level-step", "Volume step", "Шаг громкости", &[("2%", "2%"), ("5%", "5%"), ("10%", "10%")], 1),
    setting("centre-music", "Show music", "Показывать музыку", &[], 1),
    setting("centre-brightness", "Show brightness", "Показывать яркость", &[], 1),
    setting("centre-night", "Show night light", "Показывать ночной свет", &[], 1),
    setting("centre-win-a", "Open with Win+A", "Открывать по Win+A", &[], 0),
    setting("dock-music", "Show music in the dock", "Показывать музыку в доке", &[], 1),
    setting("lyrics", "Song lyrics from lrclib.net", "Текст песен с lrclib.net", &[], 0),
];
const CLOCK: usize = 0;
const PLACE: usize = 1;
const KEYS: usize = 2;
const SIDE: usize = 3;
const STAY: usize = 4;
const STEP: usize = 5;
const MUSIC: usize = 6;
const BRIGHT: usize = 7;
const NIGHT: usize = 8;
const WIN_A: usize = 9;
pub const DOCK_MUSIC: usize = 10;
pub const LYRICS: usize = 11;

// ---------- the machine ----------
#[derive(Clone, PartialEq, Default)]
pub struct State {
    pub volume: Option<(f32, bool)>, // level, muted
    pub player: Option<f32>, // its own volume, read while the player is open
    pub bright: Option<f32>,
    pub on: [Option<bool>; 3], // Wi-Fi, Bluetooth, night light; None: there is no such thing
    pub network: String,
}
pub enum Order {
    Volume(f32, bool),
    Player(f32),
    Bright(f32),
    Switch(usize, bool),
}
unsafe fn speakers() -> Win<IAudioEndpointVolume> {
    let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    all.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)
}
/// Volumes of everything the player plays through: browsers have several.
unsafe fn voices(app: &str, programs: &[shell::Program]) -> Win<Vec<ISimpleAudioVolume>> {
    let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let sounds: IAudioSessionManager2 = all.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
    let list = sounds.GetSessionEnumerator()?;
    let mut out = vec![];
    for i in 0..list.GetCount()? {
        let one: IAudioSessionControl2 = list.GetSession(i)?.cast()?;
        if one.GetProcessId().is_ok_and(|id| shell::heard(app, &shell::exe(id), programs)) {
            out.push(one.cast()?);
        }
    }
    Ok(out)
}
/// Brightness of the built-in screen, after setting it if asked.
/// ponytail: external monitors need DDC/CI (dxva2); add it when someone has one.
unsafe fn screen(set: Option<f32>) -> Option<f32> {
    const QUERY: u32 = 0x230498; // IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS, then SET
    const SET: u32 = 0x23049c;
    let h = CreateFileW(w!(r"\\.\LCD"), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    let (mut b, mut n) = ([0u8; 3], 0); // which one counts (1 mains, 2 battery), on mains, on battery
    let ask = |b: &mut [u8; 3], n: &mut u32| DeviceIoControl(h, QUERY, null(), 0, b.as_mut_ptr().cast(), 3, n, null_mut()) != 0 && *n == 3;
    let mut ok = ask(&mut b, &mut n);
    if let Some(v) = set.filter(|_| ok) {
        let v = (v * 100.).round() as u8;
        let new = if b[0] & 1 != 0 { [b[0], v, b[2]] } else { [b[0], b[1], v] };
        DeviceIoControl(h, SET, new.as_ptr().cast(), 3, null_mut(), 0, &mut n, null_mut());
        ok = ask(&mut b, &mut n);
    }
    CloseHandle(h);
    ok.then(|| b[if b[0] & 1 != 0 { 1 } else { 2 }] as f32 / 100.)
}
/// Windows has no interface for the night light, only this record. Known forms only:
/// anything else is left alone and the switch disappears.
const LIGHT: *const u16 = w!(r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate");
fn lit(d: &[u8]) -> Option<bool> {
    if d.len() < 41 || d[..4] != [0x43, 0x42, 1, 0] {
        return None;
    }
    match (d[18], &d[23..25]) {
        (0x15, [0x10, 0]) => Some(true),
        (0x13, _) => Some(false),
        _ => None,
    }
}
fn flipped(d: &[u8]) -> Option<Vec<u8>> {
    let mut d = d.to_vec();
    if lit(&d)? {
        d.drain(23..25);
        d[18] = 0x13;
    } else {
        d.splice(23..23, [0x10, 0]);
        d[18] = 0x15;
    }
    // The time of the change has to move on, or Windows ignores the record.
    let i = (10..15).find(|&i| d[i] != 0xff)?;
    d[i] += 1;
    Some(d)
}
unsafe fn night(set: Option<bool>) -> Option<bool> {
    let (mut b, mut n) = ([0u8; 256], 256u32);
    if RegGetValueW(HKEY_CURRENT_USER, LIGHT, w!("Data"), RRF_RT_REG_BINARY, null_mut(), b.as_mut_ptr().cast(), &mut n) != 0 {
        return None;
    }
    let old = &b[..n as usize];
    let is = lit(old)?;
    if set.is_none_or(|s| s == is) {
        return Some(is);
    }
    let new = flipped(old)?;
    let ok = RegSetKeyValueW(HKEY_CURRENT_USER, LIGHT, w!("Data"), REG_BINARY, new.as_ptr().cast(), new.len() as u32) == 0;
    Some(is != ok)
}
fn radios() -> Win<Vec<Radio>> {
    let list = Radio::GetRadiosAsync()?.get()?;
    Ok(list.into_iter().collect())
}
const KINDS: [RadioKind; 2] = [RadioKind::WiFi, RadioKind::Bluetooth];
fn turn(k: usize, on: bool) -> Win<()> {
    if Radio::RequestAccessAsync()?.get()? == RadioAccessStatus::Allowed {
        for r in radios()?.iter().filter(|r| r.Kind() == Ok(KINDS[k])) {
            r.SetStateAsync(if on { RadioState::On } else { RadioState::Off })?.get()?;
        }
    }
    Ok(())
}
fn network() -> Win<String> {
    let p = NetworkInformation::GetInternetConnectionProfile()?;
    Ok(if p.IsWlanConnectionProfile()? { p.ProfileName()?.to_string() } else { String::new() })
}
/// Reads and sets everything off the UI thread: some of it answers slowly.
pub fn watch(orders: Receiver<Order>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut st = State::default();
        for beat in 0u32.. {
            let first = match orders.recv_timeout(Duration::from_millis(120)) {
                Err(RecvTimeoutError::Disconnected) => return,
                o => o.ok(),
            };
            let mut todo: Vec<Order> = vec![];
            for o in first.into_iter().chain(orders.try_iter()) {
                // Of a dragged slider only the last place matters.
                todo.retain(|t| matches!(t, Order::Switch(..)) || discriminant(t) != discriminant(&o));
                todo.push(o);
            }
            let out = speakers();
            let mut all = beat.is_multiple_of(16);
            let s = SHARED.lock().unwrap();
            let app = s.media.as_ref().filter(|_| s.player).map(|m| (m.app.clone(), s.programs.clone()));
            drop(s);
            let voices = app.and_then(|(app, programs)| voices(&app, &programs).ok()).unwrap_or_default();
            for o in todo {
                match o {
                    Order::Volume(v, mute) => {
                        if let Ok(e) = &out {
                            let _ = e.SetMasterVolumeLevelScalar(v, null());
                            let _ = e.SetMute(mute, null());
                        }
                    }
                    Order::Player(v) => {
                        for one in &voices {
                            let _ = one.SetMasterVolume(v, null());
                            let _ = one.SetMute(false, null());
                        }
                    }
                    Order::Bright(v) => {
                        screen(Some(v));
                    }
                    Order::Switch(2, on) => {
                        night(Some(on));
                        all = true;
                    }
                    Order::Switch(k, on) => {
                        let _ = turn(k, on);
                        all = true;
                    }
                }
            }
            st.volume = out.and_then(|e| Ok((e.GetMasterVolumeLevelScalar()?, e.GetMute()?.as_bool()))).ok();
            let loud = |v: &ISimpleAudioVolume| Some(if v.GetMute().ok()?.as_bool() { 0. } else { v.GetMasterVolume().ok()? });
            st.player = voices.iter().filter_map(loud).reduce(f32::max);
            st.bright = screen(None);
            if all {
                let list = radios().unwrap_or_default();
                for (k, kind) in KINDS.iter().enumerate() {
                    let mut of = list.iter().filter(|r| r.Kind().as_ref() == Ok(kind)).peekable();
                    st.on[k] = of.peek().is_some().then(|| of.any(|r| r.State() == Ok(RadioState::On)));
                }
                st.on[2] = night(None);
                st.network = network().unwrap_or_default();
            }
            let mut s = SHARED.lock().unwrap();
            if s.machine.as_ref() != Some(&st) {
                s.machine = Some(st.clone());
            }
        }
    }
}
/// Puts Windows' own black box for volume and brightness away, or brings it back.
pub unsafe fn native(hide: bool) {
    const AWAY: i32 = -32000;
    let mut h = null_mut();
    loop {
        h = FindWindowExW(null_mut(), h, w!("NativeHWNDHost"), null());
        if h.is_null() {
            return;
        }
        let ours = !FindWindowExW(h, null_mut(), w!("DirectUIHWND"), null()).is_null();
        let mut r = zeroed();
        GetWindowRect(h, &mut r);
        // Off the screen, or its title would stand in the corner each time Windows shows it.
        if ours && ((IsIconic(h) != 0) != hide || hide && r.left != AWAY) {
            if hide {
                ShowWindowAsync(h, SW_MINIMIZE);
                SetWindowPos(h, null_mut(), AWAY, AWAY, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            } else {
                ShowWindowAsync(h, SW_SHOWNOACTIVATE);
                ShowWindowAsync(h, SW_HIDE);
            }
        }
    }
}

// ---------- the panel ----------
pub const WIDTH: f32 = 340.;
pub const PAD: f32 = 14.;
const GAP: f32 = 10.;
const THICK: f32 = 46.; // of a slider
const TALL: f32 = 506.; // no page is taller
pub const INNER: f32 = WIDTH - PAD * 2.;
pub const LINE: f32 = 36.; // of the settings
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Nothing, // on a card
    Switch(usize),
    More(usize), // its page in the Windows settings
    Previous,
    Toggle,
    Next,
    Seek, // only in the player
    Loud, // and this
    Volume,
    Mute,
    Bright,
    Windows,
    Custom,
    Back,
    Row(usize),
    Choice(usize, usize),
    Item(usize), // of a list
    Pill(usize), // the button in it
    Flip,        // the switch of the page
    Link(usize),
    Turn(i32), // the calendar
}
pub type Area = (f32, f32, f32, f32);

pub struct Centre {
    pub sheet: Sheet,
    pub level: Sheet,
    pub prefs: [u8; SETTINGS.len()],
    pub changed: bool, // the settings, not yet saved
    pub page: Page,
    root: bool, // opened by itself, not from the first page
    pub rows: Vec<Row>,
    pub top: usize, // the first one in view
    pub asking: Option<(String, String)>, // the password of this network
    pub month: i32, // from this one
    pub asks: Option<Receiver<Ask>>, // for the worker of the lists
    pub ask: Sender<Ask>,
    told_page: Page,
    pub front: HWND, // where the user types
    quiet: Option<Instant>, // came by a key, does not take the keyboard
    clicked: Option<(String, Instant)>,
    swipe: Option<Swipe>,
    tilted: Instant, // the last push of the touchpad
    pub old: bool, // the Windows taskbar is wanted
    pub now: State,
    pub shown: [f32; 2], // volume and brightness, easing towards now
    pub hover: Option<Hit>,
    pub media: Option<MediaInfo>,
    pub keys: Option<Sender<MediaKey>>,
    pub orders: Option<Receiver<Order>>, // for the worker
    pub order: Sender<Order>,
    drag: Option<Hit>,
    what: usize, // the level shows 0 volume, 1 brightness
    until: Instant,
    since: Instant,
    last: Instant,
    known: bool,
    touched: [Option<Instant>; 2], // sliders, switches: what the worker read before is old
    beat: u32,
    pub docked: bool, // the dock is out and shows the time itself
    pub bare: bool, // no clock either: the wallpaper is to be seen
    clock: HWND,
    told: Option<(String, u8, u32, [i32; 4])>, // what the clock shows: time, place, scale, screen
}
/// The part of a slider its value takes: a round drop at nothing, the whole at full.
pub fn fill((x, y, w, h): Area, v: f32) -> Area {
    if h > w {
        let l = w + (h - w) * v;
        (x, y + h - l, w, l)
    } else {
        (x, y, h + (w - h) * v, h)
    }
}
/// The clock's place on screen, width and pixels.
fn clock(time: &str, place: u8, a: RECT, s: f32) -> (POINT, i32, Vec<u32>) {
    let (wide, high) = (paint::measure(time, 15., paint::BOLD) + 24., 30.);
    let px = |v: f32| (v * s).round() as i32;
    let (w, h, gap) = (px(wide), px(high), px(20.));
    let mut out = vec![0; (w * h) as usize];
    Paint::new(&mut out, w, h, s, 0.).pill(wide, high, time);
    let x = match place {
        0 | 3 => a.left + gap,
        1 => (a.left + a.right - w) / 2,
        _ => a.right - gap - w,
    };
    let y = if place < 3 { a.top + gap } else { a.bottom - gap - h };
    (POINT { x, y }, w, out)
}
/// The next stop of the volume; steps land on round numbers.
fn next(v: f32, step: f32, way: i32) -> f32 {
    let at = v * 100. / step;
    let to = if way > 0 { (at + 0.05).floor() + 1. } else { (at - 0.05).ceil() - 1. };
    (to * step / 100.).clamp(0., 1.)
}
/// A notification pushed aside, with a held button or two fingers on the touchpad.
pub struct Swipe {
    id: String,
    x: f32,
    held: Option<f32>, // where it was taken
    moved: bool,
    goal: Option<f32>, // where it goes when let go
    pace: f32,
    last: Instant,
}
impl Swipe {
    fn new(id: String, held: Option<f32>) -> Self {
        Self { id, x: 0., held, moved: false, goal: None, pace: 0., last: Instant::now() }
    }
}
pub fn far(x: f32) -> bool {
    x.abs() > INNER * 0.35
}
/// Out, if it was pushed far or fast enough; back otherwise.
fn rest(x: f32, pace: f32) -> f32 {
    if far(x) || x.abs() > 20. && pace * x.signum() > 600. { INNER.copysign(x) } else { 0. }
}
/// Text from the clipboard.
pub unsafe fn pasted() -> String {
    use windows_sys::Win32::System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT};
    if OpenClipboard(null_mut()) == 0 {
        return String::new();
    }
    let h = GetClipboardData(CF_UNICODETEXT as u32);
    let p = if h.is_null() { null_mut() } else { GlobalLock(h) }.cast::<u16>();
    let mut out = String::new();
    if !p.is_null() {
        let most = (GlobalSize(h) / 2).min(4096);
        let text = std::slice::from_raw_parts(p, most);
        out = String::from_utf16_lossy(text.split(|c| *c == 0).next().unwrap_or_default());
        GlobalUnlock(h);
    }
    CloseClipboard();
    out
}
impl Centre {
    pub fn new(sheet: Widget, level: Widget) -> Self {
        let (order, orders) = channel();
        let (ask, asks) = channel();
        let now = Instant::now();
        Self {
            sheet: Sheet::new(sheet, 3.5),
            level: Sheet::new(level, 2.),
            prefs: SETTINGS.map(|s| s.first),
            changed: false,
            page: Page::Main,
            root: true,
            rows: vec![],
            top: 0,
            asking: None,
            month: 0,
            asks: Some(asks),
            ask,
            told_page: Page::Main,
            front: null_mut(),
            quiet: None,
            clicked: None,
            swipe: None,
            tilted: Instant::now(),
            old: false,
            now: State::default(),
            shown: [0.; 2],
            hover: None,
            media: None,
            keys: None,
            orders: Some(orders),
            order,
            drag: None,
            what: 0,
            until: now,
            since: now,
            last: now,
            known: false,
            touched: [None; 2],
            beat: 0,
            docked: false,
            bare: false,
            clock: null_mut(),
            told: None,
        }
    }
    pub fn window(&self) -> HWND {
        self.sheet.glass.hwnd
    }
    pub fn load(&mut self, key: &str, v: &str) {
        for (p, s) in self.prefs.iter_mut().zip(&SETTINGS).filter(|(_, s)| s.key == key) {
            let most = if s.choices.is_empty() { 1 } else { s.choices.len() as u8 - 1 };
            *p = v.parse().unwrap_or(s.first).min(most);
        }
    }
    pub fn save(&self) -> String {
        self.prefs.iter().zip(&SETTINGS).map(|(p, s)| format!("{}\t{p}\n", s.key)).collect()
    }
    /// Everything on the page with its place, and the height of the page. Later ones lie on top.
    pub fn layout(&self) -> (Vec<(Hit, Area)>, f32) {
        let mut out = vec![];
        let mut y = PAD;
        if !matches!(self.page, Page::Main | Page::Custom) {
            return self.list();
        }
        if self.page == Page::Custom {
            out.push((Hit::Back, (PAD, y, INNER, 32.)));
            y += 40.;
            for (i, s) in SETTINGS.iter().enumerate() {
                out.push((Hit::Row(i), (PAD, y, INNER, LINE)));
                for n in 0..s.choices.len() {
                    let w = 162. / s.choices.len() as f32;
                    out.push((Hit::Choice(i, n), (WIDTH - PAD - 168. + n as f32 * w, y + 4., w, LINE - 8.)));
                }
                y += LINE;
            }
            return (out, y + PAD);
        }
        let switches: Vec<usize> = (0..3).filter(|&k| self.now.on[k].is_some() && (k < 2 || self.prefs[NIGHT] == 1)).collect();
        let music = self.prefs[MUSIC] == 1;
        let half = (INNER - GAP) / 2.;
        let rows = switches.len() as f32 * 44. + 12.;
        let high = if music { 148. } else { rows };
        let wide = if music { half } else { INNER };
        if !switches.is_empty() {
            out.push((Hit::Nothing, (PAD, y, wide, high)));
            for (n, k) in switches.iter().enumerate() {
                let top = y + (high - rows) / 2. + 6. + n as f32 * 44.;
                out.push((Hit::Switch(*k), (PAD + 9., top + 5., 34., 34.)));
                out.push((Hit::More(*k), (PAD + 48., top, wide - 52., 44.)));
            }
        }
        if music {
            let x = if switches.is_empty() { PAD } else { PAD + half + GAP };
            let w = PAD + INNER - x;
            out.push((Hit::Nothing, (x, y, w, high)));
            for (n, h) in [Hit::Previous, Hit::Toggle, Hit::Next].into_iter().enumerate() {
                out.push((h, (x + w / 2. - 66. + n as f32 * 44., y + 100., 44., 40.)));
            }
        }
        if music || !switches.is_empty() {
            y += high + GAP;
        }
        if self.now.volume.is_some() {
            out.push((Hit::Volume, (PAD, y, INNER, THICK)));
            out.push((Hit::Mute, (PAD, y, 44., THICK)));
            y += THICK + GAP;
        }
        if self.now.bright.is_some() && self.prefs[BRIGHT] == 1 {
            out.push((Hit::Bright, (PAD, y, INNER, THICK)));
            y += THICK + GAP;
        }
        out.push((Hit::Windows, (PAD, y, half, 34.)));
        out.push((Hit::Custom, (PAD + half + GAP, y, half, 34.)));
        (out, y + 34. + PAD)
    }
    /// Which switch the page has.
    pub fn flip(&self) -> Option<usize> {
        let k = [Page::Wifi, Page::Blue].iter().position(|p| *p == self.page)?;
        self.now.on[k].map(|_| k)
    }
    /// Rows in view, their height, and how many lie side by side.
    fn view(&self) -> (usize, f32, usize) {
        match self.page {
            Page::Tray => (20, 66., 5),
            Page::News => (6, 56., 1),
            _ => (7, 48., 1),
        }
    }
    /// The same for a page with a list or the calendar.
    fn list(&self) -> (Vec<(Hit, Area)>, f32) {
        let mut y = PAD;
        let mut out = vec![(Hit::Back, (PAD, y, INNER - 80., 32.))];
        if self.flip().is_some() || self.page == Page::News && !self.rows.is_empty() {
            let w = if self.page == Page::News { 76. } else { 42. };
            out.push((Hit::Flip, (WIDTH - PAD - w - 4., y + 4., w, 24.)));
        }
        if self.page == Page::Date {
            out.push((Hit::Turn(-1), (WIDTH - PAD - 72., y, 34., 32.)));
            out.push((Hit::Turn(1), (WIDTH - PAD - 36., y, 34., 32.)));
            return (out, y + 40. + 26. + 6. * 36. + PAD);
        }
        y += 40.;
        let (most, high, side) = self.view();
        let seen = self.rows.len().saturating_sub(self.top).min(most);
        let lines = self.rows.len().min(most).div_ceil(side).max(1) as f32;
        out.push((Hit::Nothing, (PAD, y, INNER, lines * high + 8.)));
        for n in 0..seen {
            let w = (INNER - 8.) / side as f32;
            let a = (PAD + 4. + (n % side) as f32 * w, y + 4. + (n / side) as f32 * high, w, high);
            out.push((Hit::Item(self.top + n), a));
            if let Some(w) = self.pill(self.top + n) {
                out.push((Hit::Pill(self.top + n), (a.0 + a.2 - w - 8., a.1 + (high - 28.) / 2., w, 28.)));
            }
        }
        y += lines * high + 8. + GAP;
        let links = self.links().len();
        for n in 0..links {
            let w = (INNER - GAP * (links as f32 - 1.)) / links as f32;
            out.push((Hit::Link(n), (PAD + n as f32 * (w + GAP), y, w, 34.)));
        }
        (out, y + 34. + PAD)
    }
    /// Width of the button in a row, if it has one.
    pub fn pill(&self, i: usize) -> Option<f32> {
        let r = self.rows.get(i)?;
        match self.page {
            Page::News => Some(28.),
            Page::Wifi if r.on => Some(94.),
            Page::Blue if r.on && r.click == Click::Go => Some(94.),
            _ => None,
        }
    }
    /// Names of what leads to Windows itself, and where.
    pub fn links(&self) -> &'static [(&'static str, &'static str, &'static str)] {
        match self.page {
            Page::Wifi => &[("Network settings", "Параметры сети", "ms-settings:network")],
            Page::Blue => &[("Add a device", "Добавить", "ms-settings:bluetooth"), ("Wireless displays", "Экраны", "ms-settings-connectabledevices:devicediscovery")],
            Page::Lang => &[("Language settings", "Параметры языка", "ms-settings:regionlanguage")],
            Page::News => &[("Focus assist", "Фокусировка", "ms-settings:quiethours"), ("Action center", "Центр Windows", "ms-actioncenter:")],
            _ => &[("Windows taskbar", "Панель Windows", "")],
        }
    }
    fn at(&self, p: POINT) -> Option<Hit> {
        let (x, y) = self.sheet.inside(p);
        let hit = |a: &Area| x >= a.0 && x < a.0 + a.2 && y >= a.1 && y < a.1 + a.3;
        self.layout().0.iter().rev().find(|(_, a)| hit(a)).map(|(h, _)| *h)
    }
    /// Opens or closes a page; the corner is the bottom right one.
    pub unsafe fn toggle(&mut self, page: Page, corner: POINT, s: f32) {
        if self.sheet.open {
            if self.page == page || page == Page::Main {
                self.sheet.open = false;
            } else {
                self.show(page);
                self.root = true;
            }
            return;
        }
        (self.hover, self.drag, self.since, self.quiet) = (None, None, Instant::now(), None);
        self.front = GetForegroundWindow();
        self.turn(page);
        self.root = true;
        self.media = SHARED.lock().unwrap().media.clone();
        self.shown = self.goal();
        self.fit(corner, s);
        let b = self.sheet.glass.body();
        self.sheet.still(RECT { top: b.bottom - (TALL * s) as i32, ..b });
        self.sheet.raise(tr("Control center", "Центр управления"), 0);
        self.paint();
        self.sheet.appear();
        self.sheet.focus();
    }
    fn fit(&mut self, corner: POINT, s: f32) {
        let h = self.layout().1;
        let soft = if self.page != Page::Main { 9. } else { 4.5 }; // the others are all small text
        if self.sheet.soft != soft {
            self.sheet.refocus(soft);
        }
        self.sheet.shape((WIDTH, h, 28.), |w, h| POINT { x: corner.x - w, y: corner.y - h }, s);
    }
    fn refit(&mut self) {
        let b = self.sheet.glass.body();
        self.fit(POINT { x: b.right, y: b.bottom }, self.sheet.glass.scale);
        self.paint();
    }
    fn goal(&self) -> [f32; 2] {
        [self.now.volume.map_or(0., |v| v.0), self.now.bright.unwrap_or(0.)]
    }
    pub fn live(&mut self, f: &Frame) {
        if self.sheet.live(f) {
            self.paint();
        }
        if self.level.live(f) {
            self.paint_level();
        }
    }
    /// How white the glass in a slider is; quiet when muted.
    fn white(&self, what: usize) -> i32 {
        if what == 0 && self.now.volume.is_some_and(|v| v.1) { 25 } else { 78 }
    }
    fn paint(&mut self) {
        if self.sheet.open || !self.sheet.hidden() {
            let (all, high) = self.layout();
            let (mut still, mut moving) = (vec![], vec![]);
            for (hit, a) in &all {
                let hot = self.hover == Some(*hit);
                match hit {
                    Hit::Nothing => still.push(Bead(*a, 20., 20)),
                    Hit::Windows | Hit::Custom | Hit::Link(_) => still.push(Bead(*a, 17., if hot { 60 } else { 20 })),
                    Hit::Volume => moving.push(Bead(fill(*a, self.shown[0]), a.3 / 2., self.white(0))),
                    Hit::Bright => moving.push(Bead(fill(*a, self.shown[1]), a.3 / 2., self.white(1))),
                    _ => (),
                }
            }
            let layer = self.sheet.draw(|p| p.under(&all, high, self.page != Page::Main));
            let marks = self.sheet.draw(|p| p.centre(self));
            self.sheet.put(layer, &still, &moving, &marks);
        }
    }
    /// How far aside a row is.
    pub fn slid(&self, i: usize) -> f32 {
        self.swipe.as_ref().filter(|w| self.rows.get(i).is_some_and(|r| r.id == w.id)).map_or(0., |w| w.x)
    }
    fn discard(&mut self, id: String) {
        self.rows.retain(|r| r.id != id);
        self.scroll(0);
        self.refit();
        let _ = self.ask.send(Ask::Drop(id));
    }
    /// Ends a swipe at once; one that was on its way out is out.
    fn land(&mut self) {
        if let Some(w) = self.swipe.take().filter(|w| w.goal.is_some_and(|g| g != 0.)) {
            self.discard(w.id);
        }
    }
    /// One step of a swipe; true when it moved.
    unsafe fn glide(&mut self, dt: f32) -> bool {
        let mut at = zeroed();
        GetCursorPos(&mut at);
        let finger = self.sheet.inside(at).0;
        let Some(w) = &mut self.swipe else { return false };
        match (w.held, w.goal) {
            (Some(from), _) => {
                let x = finger - from;
                w.moved |= x.abs() > 6.;
                if !w.moved {
                    return false;
                }
                w.pace += ((x - w.x) / dt.max(0.001) - w.pace) * 0.3;
                std::mem::replace(&mut w.x, x) != x
            }
            (_, None) => {
                if far(w.x) || w.last.elapsed() > Duration::from_millis(140) {
                    w.goal = Some(rest(w.x, 0.));
                }
                true
            }
            (_, Some(goal)) => {
                w.x += (goal - w.x) * (1. - (-dt * 20.).exp());
                if (goal - w.x).abs() < 1. {
                    self.land();
                }
                true
            }
        }
    }
    fn paint_level(&mut self) {
        let muted = self.what == 0 && self.now.volume.is_some_and(|v| v.1);
        let (w, h) = (self.level.glass.size, self.level.glass.lens.bh as f32 / self.level.glass.scale);
        let (area, v) = ((5., 5., w - 10., h - 10.), self.shown[self.what]);
        let marks = self.level.draw(|p| p.slider(area, v, self.what, muted));
        let drop = Bead(fill(area, v), area.2.min(area.3) / 2., self.white(self.what));
        self.level.put(vec![0; marks.len()], &[], &[drop], &marks);
    }
    pub unsafe fn clock_at(&self) -> Option<RECT> {
        let mut r = zeroed();
        (IsWindowVisible(self.clock) != 0 && GetWindowRect(self.clock, &mut r) != 0).then_some(r)
    }
    /// The small clock over everything. Really see-through, not a still like the other glass:
    /// it stays for hours while the picture behind it moves.
    unsafe fn tell(&mut self) {
        let place = self.prefs[PLACE];
        let away = self.bare || place == 4 && self.docked || bar::fullscreen(bar::screen());
        let on = self.prefs[CLOCK] == 1 && !away;
        let mut a: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut a as *mut RECT).cast(), 0);
        let s = GetDpiForSystem() as f32 / 96.;
        let now = on.then(|| (bar::time(), place, s.to_bits(), [a.left, a.top, a.right, a.bottom]));
        if now == self.told {
            return;
        }
        self.told = now;
        let Some((time, ..)) = &self.told else {
            ShowWindow(self.clock, SW_HIDE);
            return;
        };
        if self.clock.is_null() {
            self.clock = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
                CLASS,
                wide(tr("Clock", "Часы")).as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
        }
        let (at, w, px) = clock(time, place, a, s);
        let mut c = Canvas::new(w, px.len() as i32 / w);
        c.pixels().copy_from_slice(&px);
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as _, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as _ };
        UpdateLayeredWindow(self.clock, null_mut(), &at, &SIZE { cx: c.w, cy: c.h }, c.dc, &POINT { x: 0, y: 0 }, 0, &blend, ULW_ALPHA);
        SetWindowPos(self.clock, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS);
    }
    /// Shows the slider for a while.
    unsafe fn flash(&mut self, what: usize) {
        if self.goal()[what] != self.shown[what] && self.level.hidden() && !self.sheet.open {
            self.shown[1 - what] = self.goal()[1 - what];
        }
        self.what = what;
        self.until = Instant::now() + Duration::from_secs(1 + self.prefs[STAY] as u64);
        if self.level.hidden() {
            self.shape_level(rect(0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)), GetDpiForSystem() as f32 / 96.);
            self.level.still(self.level.glass.body());
            self.level.raise(tr("Level", "Уровень"), WS_EX_TRANSPARENT | WS_EX_NOACTIVATE);
            self.paint_level();
            self.level.appear();
        }
        self.level.open = true;
        self.paint_level();
    }
    fn shape_level(&mut self, m: RECT, s: f32) {
        let side = self.prefs[SIDE];
        let size = if side == 1 { (250., 54., 27.) } else { (58., 200., 29.) };
        let gap = (22. * s) as i32;
        let at = |w: i32, h: i32| match side {
            0 => POINT { x: m.left + gap, y: (m.top + m.bottom - h) / 2 },
            1 => {
                let below = if self.prefs[CLOCK] == 1 && self.prefs[PLACE] == 1 { (38. * s) as i32 } else { 0 };
                POINT { x: (m.left + m.right - w) / 2, y: m.top + gap + below }
            }
            _ => POINT { x: m.right - gap - w, y: (m.top + m.bottom - h) / 2 },
        };
        self.level.shape(size, at, s);
    }
    unsafe fn set(&mut self, what: usize, v: f32) {
        self.touched[0] = Some(Instant::now());
        let _ = if what == 0 {
            self.now.volume = Some((v, false));
            self.order.send(Order::Volume(v, false))
        } else {
            self.now.bright = Some(v);
            self.order.send(Order::Bright(v))
        };
    }
    fn mute(&mut self) {
        if let Some((v, m)) = self.now.volume {
            self.touched[0] = Some(Instant::now());
            self.now.volume = Some((v, !m));
            let _ = self.order.send(Order::Volume(v, !m));
        }
    }
    /// The same without the slider: the dock shows it.
    pub unsafe fn nudge(&mut self, way: i32) {
        let Some((v, _)) = self.now.volume else { return };
        match way {
            0 => self.mute(),
            _ => self.set(0, next(v, [2., 5., 10.][self.prefs[STEP] as usize], way)),
        }
    }
    /// A volume key or the wheel: up, down, or mute.
    pub unsafe fn key(&mut self, way: i32) {
        if self.now.volume.is_none() {
            return;
        }
        self.nudge(way);
        if !self.sheet.open {
            self.flash(0);
        }
        self.paint();
    }
    /// One step of everything that moves; true while something does.
    pub unsafe fn step(&mut self) -> bool {
        let dt = self.last.elapsed().as_secs_f32().min(0.017);
        self.last = Instant::now();
        self.beat = self.beat.wrapping_add(1);
        let ours = self.prefs[KEYS] == 1;
        start::LEVELS.store(ours && self.known, Relaxed);
        start::WIN_A.store(self.prefs[WIN_A] == 1, Relaxed);
        let hidden = self.bare || self.prefs[PLACE] == 4 && self.docked;
        if self.beat.is_multiple_of(8) || hidden && self.told.is_some() {
            self.tell();
        }
        if self.beat.is_multiple_of(32) {
            native(ours);
        }
        let mut fresh = false;
        // ---- news from the worker
        let s = SHARED.lock().unwrap();
        let recent = |t: Option<Instant>, ms| t.is_some_and(|t| t.elapsed() < Duration::from_millis(ms));
        let mut new = s.machine.clone();
        if self.sheet.open && s.media != self.media {
            self.media = s.media.clone();
            fresh = true;
        }
        drop(s);
        if let Some(n) = &mut new {
            if recent(self.touched[0], 600) || self.drag.is_some() {
                (n.volume, n.bright) = (self.now.volume, self.now.bright);
            }
            if recent(self.touched[1], 2500) {
                n.on = self.now.on;
            }
        }
        if let Some(n) = new.filter(|n| *n != self.now || !self.known) {
            let old = std::mem::replace(&mut self.now, n);
            let far = |a: f32, b: f32, by: f32| (a - b).abs() > by;
            let louder = matches!((old.volume, self.now.volume), (Some(a), Some(b)) if far(a.0, b.0, 0.004) || a.1 != b.1);
            // Small steps are the screen adapting to the picture by itself.
            let lighter = matches!((old.bright, self.now.bright), (Some(a), Some(b)) if far(a, b, 0.035));
            if self.known && ours && !self.sheet.open && (louder || lighter) {
                self.flash(!louder as usize);
            }
            if !self.known {
                self.shown = self.goal();
            }
            self.known = true;
            if self.sheet.open {
                self.refit();
            }
        }
        // ---- the lists
        let page = if self.sheet.open { self.page } else { Page::Main };
        if page != self.told_page {
            self.told_page = page;
            let _ = self.ask.send(Ask::Look(page));
        }
        let mut s = SHARED.lock().unwrap();
        let rows = (self.sheet.open && s.rows.0 == self.page && page != Page::Main).then(|| std::mem::take(&mut s.rows).1);
        drop(s);
        if let Some(rows) = rows.filter(|r| *r != self.rows) {
            self.rows = rows;
            self.scroll(0);
            self.refit();
        }
        // ---- a slider under the finger
        if let Some(h) = self.drag {
            let mut at = zeroed();
            GetCursorPos(&mut at);
            let what = (h == Hit::Bright) as usize;
            // The round end of the drop stays under the finger.
            let v = (((self.sheet.inside(at).0 - PAD - THICK / 2.) / (INNER - THICK)).clamp(0., 1.) * 100.).round() / 100.;
            if v != self.goal()[what] {
                self.set(what, v);
                self.shown = self.goal();
                fresh = true;
            }
        }
        // ---- motion
        let mut moving = false;
        if self.sheet.open || !self.level.hidden() {
            for (v, goal) in self.shown.iter_mut().zip([self.now.volume.map_or(0., |v| v.0), self.now.bright.unwrap_or(0.)]) {
                if *v != goal {
                    *v += (goal - *v) * (1. - (-dt * 22.).exp());
                    if (goal - *v).abs() < 0.002 {
                        *v = goal;
                    }
                    moving = true;
                }
            }
        }
        moving |= self.glide(dt);
        if fresh || moving {
            self.paint();
            if !self.level.hidden() {
                self.paint_level();
            }
        }
        if let Some(q) = self.quiet {
            self.sheet.open &= q.elapsed() < Duration::from_millis(1300);
        } else if self.sheet.open && self.since.elapsed() > Duration::from_millis(400) && GetForegroundWindow() != self.window() {
            self.sheet.open = false; // the user went elsewhere
        }
        self.level.open &= Instant::now() < self.until;
        self.sheet.fade(dt) | self.level.fade(dt) | moving
    }
    /// True when the message was for the panel and is dealt with.
    pub unsafe fn pressed(&mut self, msg: &MSG) -> bool {
        let hit = self.at(msg.pt);
        match msg.message {
            WM_MOUSEMOVE => {
                if self.drag.is_none() && self.swipe.is_none() && hit != self.hover {
                    self.hover = hit;
                    self.paint();
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if let Some(Hit::Volume | Hit::Bright) = hit {
                    self.drag = hit;
                    SetCapture(msg.hwnd);
                }
                self.land();
                if let (Page::News, Some(Hit::Item(i))) = (self.page, self.at(msg.pt)) {
                    self.swipe = Some(Swipe::new(self.rows[i].id.clone(), Some(self.sheet.inside(msg.pt).0)));
                    SetCapture(msg.hwnd);
                }
            }
            WM_LBUTTONUP => {
                if let Some(w) = self.swipe.as_mut().filter(|w| w.held.is_some()) {
                    ReleaseCapture();
                    w.held = None;
                    if w.moved {
                        w.goal = Some(rest(w.x, w.pace));
                        return true;
                    }
                    self.swipe = None;
                }
                if self.drag.take().is_some() {
                    ReleaseCapture();
                } else if let Some(h) = hit {
                    self.act(h);
                }
            }
            WM_MOUSEWHEEL => {
                let way = if (msg.wParam >> 16) as i16 > 0 { 1 } else { -1 };
                match (hit, self.now.bright) {
                    _ if self.page == Page::Date => self.act(Hit::Turn(-way)),
                    _ if !matches!(self.page, Page::Main | Page::Custom) => {
                        self.scroll(-way);
                        self.hover = self.at(msg.pt);
                        self.paint();
                    }
                    (Some(Hit::Bright), Some(b)) => self.set(1, next(b, 5., way)),
                    _ => self.key(way),
                }
            }
            WM_MOUSEHWHEEL => {
                // The pushes that still come after a row left must not take the next one.
                let new = std::mem::replace(&mut self.tilted, Instant::now()).elapsed() > Duration::from_millis(200);
                if let (Page::News, Some(Hit::Item(i) | Hit::Pill(i)), true, None) = (self.page, hit, new, &self.swipe) {
                    self.swipe = Some(Swipe::new(self.rows[i].id.clone(), None));
                }
                if let Some(w) = self.swipe.as_mut().filter(|w| w.held.is_none() && w.goal.is_none()) {
                    w.x -= (msg.wParam >> 16) as i16 as f32 * 0.6;
                    w.last = Instant::now();
                }
            }
            WM_KEYDOWN => match msg.wParam as u16 {
                VK_ESCAPE if self.asking.is_some() => {
                    self.asking = None;
                    self.paint();
                }
                VK_ESCAPE if !self.root => self.show(Page::Main),
                VK_ESCAPE => self.sheet.open = false,
                VK_UP | VK_RIGHT if self.page == Page::Main => self.key(1),
                VK_DOWN | VK_LEFT if self.page == Page::Main => self.key(-1),
                _ => return false,
            },
            WM_CHAR => self.typed(msg.wParam as u32),
            WM_RBUTTONUP => {
                if let (Page::Tray, Some(Hit::Item(i))) = (self.page, hit) {
                    lists::poke(&self.rows[i].id, true, false, msg.pt);
                }
            }
            _ => return false,
        }
        true
    }
    /// Another page in the open panel.
    pub fn show(&mut self, page: Page) {
        self.turn(page);
        self.root = false;
        self.refit();
    }
    fn turn(&mut self, page: Page) {
        self.land();
        (self.page, self.hover, self.top, self.asking, self.month) = (page, None, 0, None, 0);
        self.rows = if page == Page::Lang { unsafe { lists::layouts(self.front) } } else { vec![] };
    }
    fn scroll(&mut self, way: i32) {
        let (most, _, side) = self.view();
        let last = self.rows.len().saturating_sub(most).next_multiple_of(side);
        self.top = self.top.saturating_add_signed(way as isize * side as isize).min(last);
    }
    /// The password of a network.
    fn typed(&mut self, ch: u32) {
        let Some((id, text)) = &mut self.asking else { return };
        match ch {
            8 => drop(text.pop()),
            13 if text.len() >= 8 => {
                let _ = self.ask.send(Ask::Join(id.clone(), Some(std::mem::take(text))));
                self.asking = None;
            }
            22 => text.extend(unsafe { pasted() }.chars().filter(|c| !c.is_control()).take(63)),
            _ => text.extend(char::from_u32(ch).filter(|c| !c.is_control())),
        }
        if let Some((_, text)) = &mut self.asking {
            while text.len() > 63 {
                text.pop();
            }
        }
        self.paint();
    }
    pub fn quiet(&self) -> bool {
        self.sheet.open && self.quiet.is_some()
    }
    /// The keyboard goes back to where it was; the panel leaves by itself.
    pub unsafe fn hush(&mut self, front: HWND) {
        (self.front, self.quiet) = (front, Some(Instant::now()));
        self.turn(Page::Lang);
        SetForegroundWindow(front);
        self.refit();
    }
    pub unsafe fn next_lang(&mut self) {
        let n = self.rows.len().max(1);
        let i = (self.rows.iter().position(|r| r.on).map_or(0, |i| i + 1)) % n;
        self.speak(i);
        self.quiet = Some(Instant::now());
    }
    unsafe fn speak(&mut self, i: usize) {
        if let Some(r) = self.rows.get(i) {
            lists::speak(self.front, &r.id);
        }
        self.rows.iter_mut().enumerate().for_each(|(n, r)| r.on = n == i);
        self.paint();
    }
    unsafe fn pick(&mut self, i: usize) {
        let Some(r) = self.rows.get(i).cloned() else { return };
        match (self.page, r.click) {
            (Page::Wifi, Click::Password) => self.asking = Some((r.id, String::new())),
            (Page::Wifi, Click::Elsewhere) => {
                bar::launch("ms-availablenetworks:");
                self.sheet.open = false;
            }
            (Page::Wifi, Click::Go) => drop(self.ask.send(Ask::Join(r.id, None))),
            (Page::Blue, Click::Go) if !r.on => drop(self.ask.send(Ask::Blue(r.id, true))),
            (Page::Lang, _) => {
                self.speak(i);
                self.sheet.open = false;
                SetForegroundWindow(self.front);
            }
            (Page::Tray, _) => {
                let mut at = zeroed();
                GetCursorPos(&mut at);
                let limit = Duration::from_millis(GetDoubleClickTime() as u64);
                let twice = self.clicked.take().is_some_and(|c| c.0 == r.id && c.1.elapsed() < limit);
                lists::poke(&r.id, false, twice, at);
                self.clicked = (!twice).then(|| (r.id, Instant::now()));
            }
            (Page::News, _) => {
                let app = r.id.split_once(' ').map_or("", |a| a.1);
                let known = SHARED.lock().unwrap().apps.iter().any(|p| !app.is_empty() && (p.id == app || p.open.ends_with(app)));
                bar::launch(&lists::opener(app, known));
                self.sheet.open = false;
            }
            _ => (),
        }
    }
    unsafe fn act(&mut self, h: Hit) {
        let (page, links) = (self.page, self.links());
        let mut open = |page: &str| {
            bar::launch(page);
            self.sheet.open = false;
        };
        match h {
            Hit::More(2) => return open("ms-settings:nightlight"),
            Hit::More(k) => return self.show([Page::Wifi, Page::Blue][k]),
            Hit::Windows => return open("ms-settings:"),
            Hit::Switch(k) => {
                let on = self.now.on[k] != Some(true);
                self.now.on[k] = Some(on);
                self.touched[1] = Some(Instant::now());
                let _ = self.order.send(Order::Switch(k, on));
            }
            Hit::Mute => self.mute(),
            Hit::Previous | Hit::Toggle | Hit::Next => {
                if let Some(k) = &self.keys {
                    let _ = k.send(match h {
                        Hit::Previous => MediaKey::Previous,
                        Hit::Toggle => MediaKey::Toggle,
                        _ => MediaKey::Next,
                    });
                }
            }
            Hit::Custom => return self.show(Page::Custom),
            Hit::Back if self.root => self.sheet.open = false,
            Hit::Back => return self.show(Page::Main),
            Hit::Flip => match self.flip() {
                Some(k) => return self.act(Hit::Switch(k)),
                None => {
                    self.rows.clear();
                    let _ = self.ask.send(Ask::Clear);
                    return self.refit();
                }
            },
            Hit::Item(i) => self.pick(i),
            Hit::Pill(i) => {
                let id = self.rows[i].id.clone();
                match self.page {
                    Page::Wifi => drop(self.ask.send(Ask::Leave)),
                    Page::Blue => drop(self.ask.send(Ask::Blue(id, false))),
                    _ => return self.discard(id),
                }
            }
            Hit::Link(n) => match (page, links[n].2) {
                (Page::Tray, _) => (self.old, self.sheet.open) = (true, false),
                (_, page) => return open(page),
            },
            Hit::Turn(by) => self.month = (self.month + by).clamp(-1200, 1200),
            Hit::Row(i) if SETTINGS[i].choices.is_empty() => {
                self.prefs[i] ^= 1;
                self.changed = true;
                self.tell();
                if i == KEYS {
                    native(self.prefs[KEYS] == 1);
                }
            }
            Hit::Choice(i, n) => {
                self.prefs[i] = n as u8;
                self.changed = true;
                self.tell();
                if i == SIDE || i == STAY {
                    // Let the new place be seen at once.
                    self.level.open = false;
                    while self.level.fade(1.) {}
                    self.flash(0);
                }
            }
            _ => (),
        }
        self.paint();
    }
    /// Closes at once and gives Windows its box back.
    pub unsafe fn restore(&mut self) {
        for s in [&mut self.sheet, &mut self.level] {
            s.open = false;
            while s.fade(1.) {}
        }
        self.told = None;
        (self.docked, self.bare) = (false, false);
        ShowWindow(self.clock, SW_HIDE);
        start::LEVELS.store(false, Relaxed);
        native(false);
    }
    /// A page over a picture, without touching the desktop.
    pub fn preview(&mut self, f: &Frame, corner: POINT, s: f32, page: Page) -> (POINT, i32, Vec<u32>) {
        self.now = State { volume: Some((0.62, false)), bright: Some(0.4), on: [Some(true), Some(false), Some(true)], network: "Home 5G".into(), player: None };
        self.shown = self.goal();
        self.media = Data::sample().media;
        self.sheet.open = true;
        (self.page, self.rows, self.root) = (page, lists::sample(page), page != Page::Custom);
        if page == Page::News {
            self.swipe = Some(Swipe { x: -120., ..Swipe::new(self.rows[0].id.clone(), None) });
        }
        self.fit(corner, s);
        self.sheet.over(f);
        self.paint();
        self.sheet.picture()
    }
    /// The slider: volume on the left or brightness at the top.
    pub fn preview_level(&mut self, f: &Frame, side: usize, s: f32) -> (POINT, i32, Vec<u32>) {
        (self.prefs[SIDE], self.what) = (side as u8, side);
        self.shape_level(rect(f.x, f.y, f.w, f.h), s);
        self.level.over(f);
        self.paint_level();
        self.level.picture()
    }
}

#[test]
fn steps_are_round() {
    let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-4, "{a} {b}");
    near(next(0.40, 5., 1), 0.45);
    near(next(0.4000001, 5., -1), 0.35);
    near(next(0.3999, 5., 1), 0.45);
    near(next(0.43, 5., 1), 0.45);
    near(next(0.43, 5., -1), 0.40);
    near(next(0.98, 10., 1), 1.);
    near(next(0., 2., -1), 0.);
}
#[test]
fn night_light_record() {
    let hex = "43420100 0A020100 2A06FB8E D7D6062A 2B0E1343 420100D0 0A02C614 E7BE9193 E6E6FBED 01000000 00";
    let hex = hex.replace(' ', "");
    let off: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()).collect();
    assert_eq!(lit(&off), Some(false));
    let on = flipped(&off).unwrap();
    assert_eq!((lit(&on), on.len()), (Some(true), off.len() + 2));
    let mut back = flipped(&on).unwrap();
    back[10] -= 2;
    assert_eq!(back, off);
    assert_eq!(lit(&[0; 50]), None, "an unknown form is left alone");
    assert_eq!(lit(&off[..20]), None);
}
#[test]
fn pages_fit() {
    let pane = bar::pane;
    let mut c = Centre::new(pane(), pane());
    for page in [Page::Main, Page::Custom, Page::Wifi, Page::Blue, Page::Tray, Page::Lang, Page::Date, Page::News] {
        c.page = page;
        c.rows = vec![Row { on: true, ..Row::default() }; 33];
        c.scroll(99);
        assert!(c.top + c.view().0 >= 33, "the end can be reached");
        for bits in 0..64u32 {
            let bit = |i: u32| bits >> i & 1 == 1;
            c.now = State { volume: bit(0).then_some((0.5, false)), bright: bit(1).then_some(0.5), on: [2, 3, 4].map(|i| bit(i).then_some(true)), ..Default::default() };
            c.prefs[MUSIC] = bit(5) as u8;
            let (all, h) = c.layout();
            assert!(h <= TALL);
            assert!(all.iter().all(|(_, a)| a.0 >= PAD && a.0 + a.2 <= WIDTH - PAD + 0.01 && a.1 + a.3 <= h));
        }
    }
}
#[test]
#[ignore = "reads this computer"]
fn reads_the_machine() {
    let (order, orders) = channel();
    thread::spawn(|| watch(orders));
    thread::sleep(Duration::from_secs(4));
    let s = SHARED.lock().unwrap().machine.clone().unwrap();
    println!("volume {:?} brightness {:?} switches {:?} network known {}", s.volume, s.bright, s.on, !s.network.is_empty());
    drop(order);
}
#[test]
#[ignore = "timing, run by hand"]
fn paint_speed() {
    unsafe {
        let (mut t, input) = (0, GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() });
        GdiplusStartup(&mut t, &input, null_mut());
    }
    let mut c = Centre::new(bar::pane(), bar::pane());
    let f = Frame { px: vec![0xff806040; 1920 * 1080], w: 1920, h: 1080, x: 0, y: 0 };
    c.preview(&f, POINT { x: 1900, y: 980 }, 1.25, Page::Main);
    c.preview_level(&f, 0, 1.25);
    let mut run = |what: &str, paint: fn(&mut Centre)| {
        let t = Instant::now();
        for i in 0..50 {
            c.shown = [i as f32 / 50.; 2];
            paint(&mut c);
        }
        println!("{what} {:.1} ms", t.elapsed().as_secs_f32() * 20.);
    };
    run("panel", Centre::paint);
    run("slider", Centre::paint_level);
}
#[test]
#[ignore = "reads this computer"]
fn finds_the_players_volume() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let session = windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager::RequestAsync().unwrap().get().unwrap().GetCurrentSession();
        let Ok(app) = session.and_then(|s| s.SourceAppUserModelId()) else { return println!("no player") };
        let programs = shell::Shell::default().programs();
        let icons = programs.iter().filter(|p| shell::plays(&app.to_string(), &p.id, &p.exe)).count();
        let all = voices(&app.to_string(), &programs).unwrap();
        println!("player {app}: {icons} icons, {} voices {:?}", all.len(), all.iter().map(|v| v.GetMasterVolume().unwrap()).collect::<Vec<_>>());
    }
}
#[test]
fn swipes_leave_or_return() {
    assert_eq!(rest(-150., 0.), -INNER); // far
    assert_eq!(rest(40., 900.), INNER); // fast
    assert_eq!(rest(40., -900.), 0.); // thrown back
    assert_eq!(rest(-60., 0.), 0.);
}
