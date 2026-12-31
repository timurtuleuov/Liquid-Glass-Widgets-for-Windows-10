//! The dock: our own taskbar. The Windows one stays hidden behind it and returns on exit.
use super::*;
use lists::Page;
use shell::{is_app, title, windows_on_top_first, Net, Program};
const EDGE: f32 = 12.; // window margin around the glass
const HEIGHT: f32 = 64.;
const LOW: f32 = 8.; // between the glass and the screen edge
const RADIUS: f32 = 32.;
const TIP: f32 = 30.;
const TOOLS: f32 = 42.; // the label of a player has keys
pub const KEY: f32 = 38.;
const DOCK: usize = 0;
const STATUS: usize = 1;
const LABEL: usize = 2;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Spot {
    Start,
    App(usize),
    More,
    Language,
    Network,
    Volume,
    Battery,
    Clock,
    Center,
    Music,
}
/// The keys on the label of a player and their left edges.
pub fn keys_at(w: f32) -> [(control::Hit, f32); 3] {
    use control::Hit::*;
    [(Previous, w - 8. - KEY * 3.), (Toggle, w - 8. - KEY * 2.), (Next, w - 8. - KEY)]
}
/// Everything drawn on the bar; it is redrawn when this changes.
#[derive(Clone, PartialEq, Default)]
pub struct Look {
    pub programs: Vec<Program>,
    pub active: isize,
    pub warm: Vec<(Spot, f32)>, // hover, 0 to 1
    pub icon: f32,
    pub time: String,
    pub date: String,
    pub language: String,
    pub net: Net,
    pub volume: Option<(f32, bool)>,
    pub battery: Option<(f32, bool)>,
    pub media: Option<MediaInfo>,
    pub wave: music::Wave,
    pub level: Option<(f32, bool)>, // the music tile shows the volume for a moment
    pub tint: u32, // of the wave, from what is behind it
}
impl Look {
    /// Places on the dock, their left edges and widths, then the full width.
    pub fn dock(&self) -> (Vec<(Spot, f32, f32)>, f32) {
        let (pad, gap) = ((HEIGHT - self.icon) / 2., self.icon * 0.2);
        let mut x = pad;
        let spots = [Spot::Start].into_iter().chain((0..self.programs.len()).map(Spot::App)).chain(self.media.iter().map(|_| Spot::Music));
        let out = spots
            .map(|s| {
                if matches!(s, Spot::App(0) | Spot::Music) {
                    x += gap + 1.; // the divider
                }
                let at = (s, x, self.icon);
                x += self.icon + gap;
                at
            })
            .collect();
        (out, x - gap + pad)
    }
    pub fn status(&self) -> (Vec<(Spot, f32, f32)>, f32) {
        let mut x = 10.;
        let wide = [
            (Spot::More, 28.),
            (Spot::Language, 34.),
            (Spot::Network, 32.),
            (Spot::Volume, 32.),
            (Spot::Battery, if self.battery.is_some() { 44. } else { 0. }),
            (Spot::Clock, 76.),
            (Spot::Center, 34.),
        ];
        let out = wide.into_iter().filter(|s| s.1 > 0.).map(|(s, w)| {
            x += w;
            (s, x - w, w)
        });
        (out.collect(), x + 10.)
    }
    pub fn warmth(&self, s: Spot) -> f32 {
        self.warm.iter().find(|w| w.0 == s).map_or(0., |w| w.1)
    }
}

/// The one rule. On a free desktop the bar is always there. Over a program it comes when the
/// cursor touches the bottom edge and stays while the cursor is on it. Never over a fullscreen one.
fn wanted(covered: bool, full: bool, edge: bool, up: bool, over: bool) -> bool {
    !covered || (!full && (edge || (up && over)))
}

pub struct Bar {
    pub on: bool,
    pub away: bool, // sent off the free desktop by hand, comes at the edge as over a program
    glass: Vec<Widget>, // dock, status, label
    look: Look, // on screen
    next: Look, // latest facts
    open: f32, // 0 below the screen, 1 in place
    speed: f32,
    up: bool,
    wish: Instant, // when the bar was last wanted
    covered: (bool, bool), // confirmed, latest
    full: bool,
    hover: Option<Spot>,
    since: Instant,
    down: Option<Spot>,
    label: Option<Spot>,
    tools: bool, // the label has keys
    tool: Option<control::Hit>, // the one under the cursor
    keyed: Option<control::Hit>, // the one drawn so
    beat: u32,
    last: Instant,
    peek: Option<Instant>, // the Windows taskbar is out
    pub panel: start::Panel,
    pub centre: control::Centre,
    pub player: music::Player,
    pub loud: Instant, // until then the music tile shows the volume
    plain: Vec<u32>, // the dock without the wave: the icons are slow to draw
}
fn tray() -> HWND {
    unsafe { FindWindowW(w!("Shell_TrayWnd"), null()) }
}
/// Whole-window opacity of the Windows taskbar; None removes it.
unsafe fn opacity(h: HWND, alpha: Option<u8>) {
    let style = GetWindowLongW(h, GWL_EXSTYLE);
    let layered = WS_EX_LAYERED as i32;
    if h.is_null() || (style & layered != 0) == alpha.is_some() {
        return;
    }
    SetWindowLongW(h, GWL_EXSTYLE, style ^ layered);
    if let Some(a) = alpha {
        SetLayeredWindowAttributes(h, 0, a, LWA_ALPHA);
    }
    RedrawWindow(h, null(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN);
}
/// Windows' own auto-hide makes Explorer give up the row it reserves, so programs get the full
/// height. The marker file remembers across crashes that it was us who turned it on.
unsafe fn free_row(on: bool) {
    let marker = settings_path().with_file_name("autohide-was-off");
    let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: tray(), ..zeroed() };
    let state = SHAppBarMessage(ABM_GETSTATE, &mut data) as u32;
    let mut set = |state: u32| {
        data.lParam = state as LPARAM;
        SHAppBarMessage(ABM_SETSTATE, &mut data);
    };
    if on && state & ABS_AUTOHIDE == 0 {
        let _ = fs::create_dir_all(marker.parent().unwrap());
        if fs::write(&marker, "").is_ok() {
            set(state | ABS_AUTOHIDE);
        }
    } else if !on && marker.exists() {
        set(state & !ABS_AUTOHIDE);
        let _ = fs::remove_file(marker);
    }
}
pub unsafe fn screen() -> RECT {
    rect(0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
}
fn holds(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}
unsafe fn class(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = GetClassNameW(h, b.as_mut_ptr(), 64);
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}
/// Key and whether it goes down.
pub unsafe fn keys(list: &[(u16, bool)]) {
    let all: Vec<INPUT> = list
        .iter()
        .map(|&(vk, down)| {
            let mut i: INPUT = zeroed();
            i.r#type = INPUT_KEYBOARD;
            i.Anonymous.ki.wVk = vk;
            i.Anonymous.ki.dwFlags = if down { 0 } else { KEYEVENTF_KEYUP };
            i
        })
        .collect();
    SendInput(all.len() as u32, all.as_ptr(), size_of::<INPUT>() as i32);
}
/// Off the UI thread: a slow program must not freeze the glass.
pub fn launch(what: &str) {
    let what = wide(what);
    thread::spawn(move || unsafe {
        use windows::Win32::System::Com::*;
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteW(null_mut(), null(), what.as_ptr(), null(), null(), SW_SHOWNORMAL);
    });
}
unsafe fn focus(h: HWND) {
    if IsIconic(h) != 0 {
        ShowWindowAsync(h, SW_RESTORE);
    }
    SetForegroundWindow(h);
}

/// A film or a game has the whole monitor.
pub unsafe fn fullscreen(m: RECT) -> bool {
    let front = GetForegroundWindow();
    let mut r = zeroed();
    GetWindowRect(front, &mut r);
    let bare = GetWindowLongW(front, GWL_STYLE) as u32 & WS_THICKFRAME == 0;
    bare && r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
        && !matches!(&*class(front), "WorkerW" | "Progman" | "Windows.UI.Core.CoreWindow" | "Shell_TrayWnd" | "ForegroundStaging" | "MultitaskingViewFrame" | "XamlExplorerHostIslandWindow")
}
pub unsafe fn time() -> String {
    let mut b = [0u16; 64];
    let n = GetTimeFormatEx(region(), TIME_NOSECONDS, null(), null(), b.as_mut_ptr(), 64);
    String::from_utf16_lossy(&b[..(n - 1).max(0) as usize])
}
/// Glass without a place yet.
pub fn pane() -> Widget {
    Widget {
        kind: Taskbar,
        key: "",
        size: 0.,
        hwnd: null_mut(),
        pos: POINT { x: 0, y: 0 },
        dy: 0,
        on: false,
        scale: 1.,
        lens: Lens::new(64., 64., 0., 1., 32.),
        layer: vec![],
        back: vec![],
        soft: vec![],
        out: None,
        adapt: false,
        inked: false,
    }
}

impl Bar {
    pub fn new() -> Self {
        let now = Instant::now();
        let centre = control::Centre::new(pane(), pane());
        let mut player = music::Player::new(pane());
        player.order = Some(centre.order.clone());
        Self {
            on: true,
            glass: (0..=LABEL).map(|_| pane()).collect(),
            look: Look { icon: 44., ..Default::default() },
            next: Look::default(),
            open: 0.,
            speed: 0.,
            up: false,
            wish: now,
            covered: (false, false),
            full: false,
            hover: None,
            since: now,
            down: None,
            label: None,
            tools: false,
            tool: None,
            keyed: None,
            beat: 0,
            last: now,
            peek: None,
            away: false,
            panel: start::Panel::new(pane()),
            centre,
            player,
            loud: now,
            plain: vec![],
        }
    }
    /// Opens or closes the start panel above the dock.
    pub unsafe fn start(&mut self) {
        let (m, s) = (screen(), GetDpiForSystem() as f32 / 96.);
        let bottom = m.bottom - ((LOW + HEIGHT + 10.) * s) as i32;
        self.panel.toggle((m.left + m.right) / 2, bottom, s);
    }
    /// Opens or closes a page of the control center above the right end.
    pub unsafe fn control(&mut self, page: Page) {
        let (m, s) = (screen(), GetDpiForSystem() as f32 / 96.);
        let corner = POINT { x: m.right - (LOW * s) as i32, y: m.bottom - ((LOW + HEIGHT + 10.) * s) as i32 };
        self.centre.toggle(page, corner, s);
    }
    /// The next keyboard layout, with the list of them shown for a moment.
    pub unsafe fn speak(&mut self) {
        if !self.centre.quiet() {
            let front = if self.centre.sheet.open { self.centre.front } else { GetForegroundWindow() };
            self.centre.sheet.open = false;
            self.control(Page::Lang);
            self.centre.hush(front);
        }
        self.centre.next_lang();
    }
    /// Left end of the player, with its middle over the music tile.
    pub fn over_music(&self, s: f32) -> i32 {
        let at = self.look.dock().0.into_iter().find(|p| p.0 == Spot::Music).map_or(0., |p| p.1 + p.2 / 2.);
        self.glass[DOCK].body().left + ((at - control::WIDTH / 2.) * s) as i32
    }
    /// Opens or closes the player above the wave.
    unsafe fn play(&mut self) {
        let (m, s) = (screen(), GetDpiForSystem() as f32 / 96.);
        let corner = POINT { x: self.over_music(s), y: m.bottom - ((LOW + HEIGHT + 10.) * s) as i32 };
        self.player.toggle(corner, s);
    }
    pub fn owns(&self, h: HWND) -> bool {
        !h.is_null() && self.glass.iter().any(|g| g.hwnd == h)
    }
    /// Runs every 15 ms, and once per monitor frame for as long as something moves.
    pub unsafe fn follow(&mut self, frame: &mut Arc<Frame>, frosted: bool) {
        let begun = Instant::now();
        let mut msg = zeroed();
        while {
            // An open panel moves smoother if its glass waits for the end.
            if !self.panel.sheet.open && !self.centre.sheet.open && !self.player.sheet.open {
                let fresh = SHARED.lock().unwrap().strip.take();
                if let Some(f) = fresh {
                    *frame = f;
                    self.live(frame);
                    self.draw(frame, frosted, false);
                }
            }
            let moving = (self.on && self.turn(frame, frosted)) | self.centre.step();
            // Open panels need to know what goes on behind them.
            let open = [&self.panel.sheet, &self.centre.sheet, &self.centre.level, &self.player.sheet].into_iter().filter(|s| s.open);
            SHARED.lock().unwrap().panels = open.map(|s| s.area).reduce(union);
            moving
        }
            && begun.elapsed() < Duration::from_millis(700)
            && PeekMessageW(&mut msg, null_mut(), WM_LBUTTONDOWN, WM_MOUSEWHEEL, PM_NOREMOVE) == 0
            && PeekMessageW(&mut msg, null_mut(), OPEN_START, OPEN_BLUE, PM_NOREMOVE) == 0
        {
            DwmFlush();
        }
    }
    /// What is on the screen right now where the bar is about to come: the worker, asleep
    /// until now, needs a moment for its own look.
    unsafe fn glance(&mut self, frame: &mut Arc<Frame>, frosted: bool) {
        let Some(a) = SHARED.lock().unwrap().home else { return };
        let (w, h) = (a.right - a.left, a.bottom - a.top);
        if w <= 0 || h <= 0 {
            return;
        }
        let mut c = Canvas::new(w, h);
        let dc = GetDC(null_mut());
        BitBlt(c.dc, 0, 0, w, h, dc, a.left, a.top, SRCCOPY);
        ReleaseDC(null_mut(), dc);
        let mut px = c.pixels().to_vec();
        if let Some(r) = self.centre.clock_at() {
            // Our own clock is there too, about to go: smear what is left of it over it.
            let (x0, x1) = ((r.left - a.left).clamp(1, w), (r.right - a.left).clamp(1, w));
            for y in (r.top - a.top).clamp(0, h)..(r.bottom - a.top).clamp(0, h) {
                let row = (y * w) as usize;
                let side = px[row + x0 as usize - 1];
                px[row + x0 as usize..row + x1.max(x0) as usize].fill(side);
            }
        }
        *frame = Arc::new(Frame { px, w, h, x: a.left, y: a.top });
        let mut s = SHARED.lock().unwrap();
        (s.strip, s.again, s.out) = (None, true, true);
        drop(s);
        for g in &mut self.glass[..LABEL] {
            g.on = true; // draws only then; settle shows the window
            g.draw(frame, frosted, true);
            g.on = false;
        }
    }
    unsafe fn turn(&mut self, frame: &mut Arc<Frame>, frosted: bool) -> bool {
        // After a dropped frame carry on from there: a jump would show more.
        let dt = self.last.elapsed().as_secs_f32().min(0.017);
        self.last = Instant::now();
        let (m, s) = (screen(), GetDpiForSystem() as f32 / 96.);
        let mut at = zeroed();
        GetCursorPos(&mut at);
        self.beat = self.beat.wrapping_add(1);
        if self.beat.is_multiple_of(4) || self.glass[DOCK].hwnd.is_null() {
            self.survey(m, at);
            self.stash(at);
        }
        let mut look = self.next.clone();
        look.warm = self.heat(at, dt);
        self.arrange(look, m, s, frame, frosted);

        // ---- show or hide
        let held = GetAsyncKeyState(VK_LBUTTON as i32) < 0;
        let top = m.bottom - ((HEIGHT + LOW * 2.) * s) as i32;
        let edge = at.y >= m.bottom - 1 && at.x < m.right && (!held || self.up);
        let over = at.y >= top && at.x < m.right && at.x >= m.left || self.on_tools(at);
        let now = Instant::now();
        if self.panel.sheet.open || self.centre.sheet.open || self.player.sheet.open || self.peek.is_none() && wanted(self.covered.0 || self.away, self.full, edge, self.up, over) {
            (self.wish, self.up) = (now, true);
        } else if now - self.wish > Duration::from_millis(150) {
            self.up = false;
        }
        if self.up && self.open == 0. && !self.glass[DOCK].on {
            self.glance(frame, frosted);
        }
        let goal = self.up as u8 as f32;
        // A light spring: quick to leave, softly settling.
        let mut left = dt;
        while left > 0. {
            let h = left.min(0.004);
            self.speed += ((goal - self.open) * 420. - self.speed * 36.) * h;
            self.open += self.speed * h;
            left -= h;
        }
        let still = (goal - self.open).abs() < 0.004 && self.speed.abs() < 0.05;
        if still {
            (self.open, self.speed) = (goal, 0.);
        }
        self.settle(m, s, still && !self.up);
        self.centre.docked = self.open > 0.3;
        self.centre.bare = self.away && !self.covered.0;
        if std::mem::take(&mut self.centre.old) {
            self.peek = Some(Instant::now());
            let t = tray();
            opacity(t, None);
            ShowWindow(t, SW_SHOW);
            SetForegroundWindow(t);
        }
        let opening = self.panel.step(dt) | self.player.step(dt);
        opening || !still || self.look.warm.iter().any(|w| w.1 > 0. && w.1 < 1.)
    }
    /// The slower look around: windows, clock, programs, the Windows taskbar.
    unsafe fn survey(&mut self, m: RECT, at: POINT) {
        let ours: Vec<RECT> = self.glass[..LABEL].iter().map(|g| g.body()).collect();
        let covers = |h: &HWND| {
            let mut r: RECT = zeroed();
            IsIconic(*h) == 0
                && DwmGetWindowAttribute(*h, DWMWA_EXTENDED_FRAME_BOUNDS as _, (&mut r as *mut RECT).cast(), 16) == 0
                // A few pixels of overlap are no reason to leave.
                && ours.iter().any(|g| r.left < g.right - 6 && r.right > g.left + 6 && r.top < g.bottom && r.bottom > g.top + 6)
        };
        let front = GetForegroundWindow();
        self.full = fullscreen(m);
        let windows = windows_on_top_first();
        for &h in &windows {
            // Seen with Edge: maximised and always on top, so no other window could be brought up.
            let stuck = IsZoomed(h) != 0 && GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
            if stuck && !self.full && IsHungAppWindow(h) == 0 {
                SetWindowPos(h, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            }
        }
        let now = self.full || windows.iter().any(covers);
        // Two looks must agree, so that switching windows does not make the bar jump.
        if now == self.covered.1 {
            self.covered.0 = now;
        }
        self.covered.1 = now;
        start::CATCH.store(!self.full, std::sync::atomic::Ordering::Relaxed);

        if is_app(front) || matches!(&*class(front), "WorkerW" | "Progman") {
            self.next.active = front as isize;
        }
        let l = &mut self.next;
        let mut s = SHARED.lock().unwrap();
        if l.programs != s.programs {
            l.programs = s.programs.clone();
        }
        (l.net, l.volume) = (s.net, s.machine.as_ref().and_then(|m| m.volume));
        let music = self.centre.prefs[control::DOCK_MUSIC] == 1;
        l.media = s.media.clone().filter(|_| music);
        (s.player, s.lyrics) = (self.player.sheet.open, self.centre.prefs[control::LYRICS] == 1);
        s.listen = self.open > 0. && l.media.as_ref().is_some_and(|m| m.playing);
        let from = ours[DOCK].left.min(ours[STATUS].left);
        s.home = Some(RECT { left: from, top: ours[DOCK].top - ((TOOLS + 14.) * self.glass[DOCK].scale).max(90.) as i32, right: m.right, bottom: m.bottom });
        s.out = self.open > 0. || at.y > m.bottom - 120; // fresh glass before it is called
        drop(s);
        let mut t = zeroed();
        GetLocalTime(&mut t);
        let mut b = [0u16; 64];
        let text = |b: &[u16], n: i32| String::from_utf16_lossy(&b[..(n - 1).max(0) as usize]);
        l.time = time();
        let n = GetDateFormatEx(region(), 0, &t, w!("ddd, d MMM"), b.as_mut_ptr(), 64, null());
        l.date = text(&b, n).trim_end_matches('.').to_string();
        let layout = GetKeyboardLayout(GetWindowThreadProcessId(front, null_mut())) as usize as u32 & 0xffff;
        let n = GetLocaleInfoW(layout, LOCALE_SISO639LANGNAME, b.as_mut_ptr(), 64);
        l.language = text(&b, n).to_uppercase();
        let mut p: SYSTEM_POWER_STATUS = zeroed();
        GetSystemPowerStatus(&mut p);
        let has = p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100;
        l.battery = has.then_some((p.BatteryLifePercent as f32 / 100., p.ACLineStatus == 1));

    }
    /// Keeps the Windows taskbar away, unless it was asked for.
    unsafe fn stash(&mut self, at: POINT) {
        let (tray, front) = (tray(), GetForegroundWindow());
        if let Some(t) = self.peek {
            let mut r = zeroed();
            GetWindowRect(tray, &mut r);
            let busy = holds(&r, at)
                || matches!(&*class(front), "NotifyIconOverflowWindow" | "Windows.UI.Core.CoreWindow" | "#32768" | "TaskListThumbnailWnd");
            if busy {
                self.peek = Some(Instant::now());
            } else if t.elapsed() > Duration::from_millis(900) {
                self.peek = None;
            }
        }
        if self.peek.is_none() && !tray.is_null() && IsWindowVisible(tray) != 0 {
            free_row(true);
            opacity(tray, Some(0)); // should Explorer show it for a moment, nobody sees
            ShowWindowAsync(tray, SW_HIDE);
        }
    }
    /// The point is on the label with the keys, or on the way there from the dock.
    fn on_tools(&self, at: POINT) -> bool {
        let g = &self.glass[LABEL];
        self.tools && g.on && holds(&RECT { bottom: self.glass[DOCK].body().top, ..g.body() }, at)
    }
    fn tool_at(&self, at: POINT) -> Option<control::Hit> {
        let g = &self.glass[LABEL];
        let (b, s) = (g.body(), g.scale);
        let x = (at.x - b.left) as f32 / s;
        let keys = keys_at((b.right - b.left) as f32 / s);
        keys.into_iter().find(|k| self.on_tools(at) && at.y < b.bottom && x >= k.1 && x < k.1 + KEY).map(|k| k.0)
    }
    /// Whether this place belongs to what plays now.
    fn plays(&self, s: Spot) -> bool {
        let Some(m) = &self.look.media else { return false };
        match s {
            Spot::Music => true,
            Spot::App(i) => self.look.programs.get(i).is_some_and(|p| shell::plays(&m.app, &p.id, &p.exe)),
            _ => false,
        }
    }
    /// Finds what the point is on, in our window h.
    unsafe fn point(&mut self, h: HWND, at: POINT) {
        if self.on_tools(at) {
            self.hover = self.label; // the label stays while the cursor is on it
            return;
        }
        let mut hover = None;
        for (i, (spots, _)) in [self.look.dock(), self.look.status()].iter().enumerate() {
            let g = &self.glass[i];
            if g.hwnd == h && !h.is_null() {
                let x = (at.x - g.body().left) as f32 / g.scale;
                let reach = if i == DOCK { self.look.icon * 0.1 } else { 0. }; // no dead gaps
                hover = spots.iter().find(|s| x >= s.1 - reach && x < s.1 + s.2 + reach).map(|s| s.0);
            }
        }
        if hover != self.hover {
            (self.hover, self.since) = (hover, Instant::now());
        }
    }
    /// Moves every hover glow towards its goal.
    unsafe fn heat(&mut self, at: POINT, dt: f32) -> Vec<(Spot, f32)> {
        self.point(if self.open > 0.9 { WindowFromPoint(at) } else { null_mut() }, at);
        let hover = self.hover;
        self.tool = self.tool_at(at);
        let mut warm = self.look.warm.clone();
        if let Some(h) = hover.filter(|h| warm.iter().all(|w| w.0 != *h)) {
            warm.push((h, 0.001));
        }
        for (s, v) in warm.iter_mut() {
            let goal = match hover == Some(*s) {
                true if self.down == Some(*s) => 0.35, // pressed in
                on => on as u8 as f32,
            };
            *v += (goal - *v) * (1. - (-dt * 17.).exp());
            if (goal - *v).abs() < 0.01 {
                *v = goal;
            }
        }
        warm.retain(|w| w.1 > 0.);
        warm
    }
    unsafe fn arrange(&mut self, mut look: Look, m: RECT, s: f32, frame: &Frame, frosted: bool) {
        let px = |v: f32| (v * s).round() as i32;
        let status = look.status().1;
        // The dock is centred; many programs make it smaller rather than run into the clock.
        let room = (m.right - m.left) as f32 / s - 2. * (status + LOW * 3.);
        look.icon = 44.;
        while look.icon > 24. && look.dock().1 > room {
            look.icon -= 1.;
        }
        look.wave = SHARED.lock().unwrap().wave;
        look.level = self.centre.now.volume.filter(|_| Instant::now() < self.loud);
        let warm = |l: &Look, dock: bool| -> Vec<(Spot, f32)> {
            let on_dock = |s: Spot| matches!(s, Spot::Start | Spot::App(_) | Spot::Music);
            l.warm.iter().copied().filter(|w| on_dock(w.0) == dock).collect()
        };
        // Each piece is redrawn only for its own changes: a frame lasts 7 ms at 144 Hz.
        let (a, b, new) = (&self.look, &look, self.glass[DOCK].hwnd.is_null() || self.glass[DOCK].scale != s);
        let dock_new = new || (a.active, a.icon) != (b.active, b.icon) || a.programs != b.programs || a.media.is_some() != b.media.is_some() || warm(a, true) != warm(b, true);
        let status_new = new
            || (&a.time, &a.date, &a.language) != (&b.time, &b.date, &b.language)
            || (a.net, a.volume, a.battery) != (b.net, b.volume, b.battery)
            || warm(a, false) != warm(b, false);
        let wave_new = b.media.is_some() && (a.media != b.media || a.wave != b.wave || a.level != b.level);
        let song_new = a.media != b.media;
        // The glass has turned light or dark: its ink follows.
        let turned = |i: usize| self.glass[i].inked != self.glass[i].lens.bright;
        let (dock_new, status_new) = (dock_new || turned(DOCK), status_new || turned(STATUS));
        if dock_new {
            self.plain.clear();
        }
        self.look = look;
        let label = self.hover.filter(|_| self.up && self.down.is_none() && self.since.elapsed() > Duration::from_millis(350));
        let tools = label.is_some_and(|l| self.plays(l)) && !self.player.sheet.open;
        let tool = if tools { self.tool } else { None };
        let relabel = label != self.label || tools != self.tools || tools && (song_new || self.keyed != tool) || label.is_some() && turned(LABEL);
        if !dock_new && !status_new && !wave_new && !relabel {
            return;
        }
        (self.label, self.tools, self.keyed) = (label, tools, tool);
        let top = m.bottom - px(LOW + HEIGHT);
        let dock = self.look.dock().1;
        let left = (m.left + m.right - px(dock)) / 2;
        let right = m.right - px(LOW + status);
        if dock_new || wave_new {
            self.place(DOCK, rect(left, top, px(dock), px(HEIGHT)), s, frame, frosted);
        }
        if status_new {
            self.place(STATUS, rect(right, top, px(status), px(HEIGHT)), s, frame, frosted);
        }
        if !relabel && !status_new {
            return;
        }
        if let Some((spot, text)) = label.and_then(|l| Some((l, self.name(if tools { Spot::Music } else { l })?))) {
            let (base, spots) = if self.look.dock().0.iter().any(|p| p.0 == spot) {
                (left, self.look.dock().0)
            } else {
                (right, self.look.status().0)
            };
            let Some(at) = spots.iter().find(|p| p.0 == spot) else { return };
            let (most, more, high) = if tools { (200., 34. + KEY * 3., TOOLS) } else { (320., 28., TIP) };
            let w = px(paint::measure(&text, 13., paint::BOLD).min(most) + more);
            let x = (base + px(at.1 + at.2 / 2.) - w / 2).min(m.right - px(LOW) - w).max(m.left + px(LOW));
            self.place(LABEL, rect(x, top - px(high + 10.), w, px(high)), s, frame, frosted);
        } else if self.glass[LABEL].on {
            self.glass[LABEL].on = false;
            ShowWindow(self.glass[LABEL].hwnd, SW_HIDE);
        }
    }
    fn name(&self, s: Spot) -> Option<String> {
        Some(match s {
            Spot::Start => tr("Start", "Пуск").into(),
            Spot::App(i) => self.look.programs.get(i)?.name.clone(),
            Spot::More => tr("Hidden icons", "Скрытые значки").into(),
            Spot::Language => tr("Language", "Язык").into(),
            Spot::Network => match self.look.net {
                Net::Off => tr("Offline", "Нет сети").into(),
                Net::Wire => tr("Wired network", "Проводная сеть").into(),
                Net::Wifi(_) => "Wi-Fi".into(),
            },
            Spot::Volume => match self.look.volume {
                Some((v, false)) => format!("{} {:.0}%", tr("Volume", "Громкость"), v * 100.),
                _ => tr("Muted", "Без звука").into(),
            },
            Spot::Battery => format!("{} {:.0}%", tr("Battery", "Батарея"), self.look.battery?.0 * 100.),
            Spot::Clock => tr("Calendar", "Календарь").into(),
            Spot::Center => tr("Notifications", "Уведомления").into(),
            Spot::Music => {
                let m = self.look.media.as_ref()?;
                if m.artist.is_empty() { m.title.clone() } else { format!("{} · {}", m.title, m.artist) }
            }
        })
    }
    unsafe fn place(&mut self, i: usize, b: RECT, s: f32, frame: &Frame, frosted: bool) {
        let text = if i == LABEL { self.label.and_then(|l| self.name(if self.tools { Spot::Music } else { l })) } else { None };
        let g = &mut self.glass[i];
        if g.hwnd.is_null() {
            let through = if i == LABEL { WS_EX_TRANSPARENT } else { 0 };
            g.hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | through,
                CLASS,
                wide(Taskbar.title()).as_ptr(),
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
        let (w, h) = ((b.right - b.left) as f32 / s, (b.bottom - b.top) as f32 / s);
        let old = g.body();
        if (old.right - old.left, old.bottom - old.top) != (b.right - b.left, b.bottom - b.top) || s != g.scale {
            g.scale = s;
            let bright = g.lens.bright;
            g.lens = Lens::new(w, h, EDGE, s, RADIUS.min(h / 2.));
            (g.lens.bright, g.adapt) = (bright, true);
            let l = &mut g.lens;
            // The cursor thrown at the screen edge still hits the button above it.
            for y in l.m + l.bh..l.h {
                for x in l.m..l.m + l.bw {
                    let a = &mut l.shadow[(y * l.w + x) as usize];
                    *a = (*a).max(1);
                }
            }
            g.out = None;
        }
        g.pos = POINT { x: b.left - g.lens.m, y: b.top - g.lens.m };
        g.layer = vec![0; (g.lens.w * g.lens.h) as usize];
        g.inked = g.lens.bright;
        let kept = i == DOCK && self.plain.len() == g.layer.len();
        if kept {
            g.layer.copy_from_slice(&self.plain);
        }
        if i == DOCK {
            self.look.tint = lens::tint(&frame.crop(POINT { x: b.left, y: b.top }, g.lens.bw, g.lens.bh), g.inked);
        }
        let mut p = Paint::new(&mut g.layer, g.lens.w, g.lens.h, s, EDGE);
        p.light = g.inked;
        match i {
            DOCK if kept => p.music(&self.look),
            DOCK => {
                p.dock(&self.look);
                p.flush();
                self.plain.clone_from(&g.layer);
                p.music(&self.look);
            }
            STATUS => p.status(&self.look),
            _ if self.tools => p.keys(&text.unwrap_or_default(), w, h, self.look.media.as_ref().is_some_and(|m| m.playing), self.keyed),
            _ => p.label(&text.unwrap_or_default(), w, h),
        }
        drop(p);
        if i == LABEL {
            // Only a label with keys takes clicks.
            let style = GetWindowLongW(g.hwnd, GWL_EXSTYLE);
            let through = WS_EX_TRANSPARENT as i32;
            if (style & through == 0) != self.tools {
                SetWindowLongW(g.hwnd, GWL_EXSTYLE, style ^ through);
            }
        }
        let show = i == LABEL && !g.on;
        g.on |= show;
        g.draw(frame, frosted, true);
        if show {
            SetWindowPos(g.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }
    /// Puts the two pieces at the height the spring says.
    unsafe fn settle(&mut self, m: RECT, s: f32, gone: bool) {
        let far = (HEIGHT + LOW + EDGE) * s;
        let dy = ((1. - self.open) * far).round() as i32;
        for g in &mut self.glass[..LABEL] {
            if gone {
                if g.on {
                    g.on = false;
                    ShowWindow(g.hwnd, SW_HIDE);
                }
                continue;
            }
            if g.dy != dy || !g.on {
                g.dy = dy;
                let y = (g.pos.y + dy).min(m.bottom);
                let flags = SWP_NOSIZE | SWP_NOACTIVATE | if g.on { SWP_NOZORDER } else { SWP_SHOWWINDOW };
                if !g.on {
                    g.back.clear(); // the glass may be old: the next frame redraws it
                }
                g.on = true;
                SetWindowPos(g.hwnd, HWND_TOPMOST, g.pos.x, y, 0, 0, flags);
            }
        }
    }
    /// Open panels follow what moves behind them.
    pub fn live(&mut self, frame: &Frame) {
        self.panel.live(frame);
        self.centre.live(frame);
        self.player.live(frame);
    }
    pub fn draw(&mut self, frame: &Frame, frosted: bool, force: bool) {
        self.glass.iter_mut().for_each(|g| g.draw(frame, frosted, force));
    }

    // ---------- mouse ----------
    /// True when the message was for the bar and is dealt with.
    pub unsafe fn pressed(&mut self, msg: &MSG) -> bool {
        if !msg.hwnd.is_null() && msg.hwnd == self.panel.window() {
            return self.panel.pressed(msg);
        }
        if !msg.hwnd.is_null() && msg.hwnd == self.centre.window() {
            return self.centre.pressed(msg);
        }
        if !msg.hwnd.is_null() && msg.hwnd == self.player.window() && msg.message != WM_MOUSEWHEEL {
            return self.player.pressed(msg);
        }
        if msg.message == WM_MOUSEWHEEL && !msg.hwnd.is_null() {
            let way = if (msg.wParam >> 16) as i16 > 0 { 1 } else { -1 };
            if msg.hwnd == self.glass[STATUS].hwnd {
                self.centre.key(way);
                return true;
            }
            self.point(msg.hwnd, msg.pt);
            if msg.hwnd == self.player.window() && self.player.louder(way) {
                return true;
            }
            if msg.hwnd == self.player.window() || self.owns(msg.hwnd) && self.hover == Some(Spot::Music) {
                self.centre.nudge(way);
                self.loud = Instant::now() + Duration::from_millis(1500);
                return true;
            }
        }
        if !self.owns(msg.hwnd) {
            return false;
        }
        if msg.hwnd == self.glass[LABEL].hwnd {
            if msg.message == WM_LBUTTONUP {
                match self.tool_at(msg.pt) {
                    Some(control::Hit::Previous) => self.player.send(MediaKey::Previous),
                    Some(control::Hit::Toggle) => self.player.send(MediaKey::Toggle),
                    Some(control::Hit::Next) => self.player.send(MediaKey::Next),
                    _ => (),
                }
            }
            return (WM_LBUTTONDOWN..=WM_MBUTTONDBLCLK).contains(&msg.message);
        }
        if (WM_LBUTTONDOWN..=WM_MBUTTONDBLCLK).contains(&msg.message) {
            self.point(msg.hwnd, msg.pt); // where the click was, not where the last frame saw the cursor
        }
        match msg.message {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => self.down = self.hover,
            WM_LBUTTONUP => {
                let down = self.down.take();
                if let Some(s) = down.filter(|_| down == self.hover) {
                    self.act(s);
                }
            }
            WM_MBUTTONUP => match self.hover {
                Some(Spot::App(i)) => launch(&self.look.programs[i].open),
                Some(Spot::Music) => self.player.send(MediaKey::Toggle),
                _ => (),
            },
            WM_RBUTTONUP => match self.hover {
                Some(Spot::App(i)) => self.program_menu(i, msg),
                _ => return false,
            },
            _ => return false,
        }
        true
    }
    unsafe fn act(&mut self, s: Spot) {
        match s {
            Spot::Start => self.start(),
            Spot::Music => self.play(),
            Spot::Language => self.control(Page::Lang),
            Spot::Clock => self.control(Page::Date),
            Spot::Center => self.control(Page::News),
            Spot::Network | Spot::Volume | Spot::Battery => self.control(Page::Main),
            Spot::More => self.control(Page::Tray),
            Spot::App(i) => {
                let Some(p) = self.look.programs.get(i) else { return };
                let w = &p.windows;
                let front = GetForegroundWindow() as isize; // the dock never takes the focus itself
                match w.iter().position(|&h| h == front && IsIconic(h as HWND) == 0) {
                    _ if w.is_empty() => launch(&p.open),
                    Some(_) if w.len() == 1 => {
                        ShowWindowAsync(w[0] as HWND, SW_MINIMIZE);
                    }
                    Some(n) => focus(w[(n + 1) % w.len()] as HWND), // through its windows in turn
                    None => {
                        let top = windows_on_top_first().into_iter().find(|h| w.contains(&(*h as isize)));
                        focus(top.unwrap_or(w[0] as HWND));
                    }
                }
            }
        }
    }
    unsafe fn program_menu(&mut self, i: usize, msg: &MSG) {
        const NEW: usize = 1000;
        const CLOSE: usize = 1001;
        let Some(p) = self.look.programs.get(i).cloned() else { return };
        let m = CreatePopupMenu();
        let add = |id: usize, text: &str| {
            let text = text.replace('&', "&&");
            AppendMenuW(m, 0, id, wide(&text).as_ptr());
        };
        for (n, &h) in p.windows.iter().enumerate().take(30) {
            let text = title(h as HWND);
            add(n + 1, &text.chars().take(60).collect::<String>());
        }
        if !p.windows.is_empty() {
            AppendMenuW(m, MF_SEPARATOR, 0, null());
        }
        add(NEW, if p.windows.is_empty() { tr("Open", "Открыть") } else { tr("New window", "Новое окно") });
        if !p.windows.is_empty() {
            add(CLOSE, if p.windows.len() > 1 { tr("Close all windows", "Закрыть все окна") } else { tr("Close window", "Закрыть окно") });
        }
        SetForegroundWindow(msg.hwnd);
        let top = self.glass[DOCK].body().top;
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_CENTERALIGN, msg.pt.x, top, 0, msg.hwnd, null());
        DestroyMenu(m);
        match id as usize {
            0 => (),
            NEW => launch(&p.open),
            CLOSE => p.windows.iter().for_each(|&h| {
                PostMessageW(h as HWND, WM_CLOSE, 0, 0);
            }),
            n => focus(p.windows[n - 1] as HWND),
        }
    }
    /// Off the desktop at once, even from under the cursor, or back.
    pub fn send(&mut self, away: bool) {
        self.away = away;
        self.up &= !away;
    }
    /// Gives the Windows taskbar back as it was.
    pub unsafe fn restore(&mut self) {
        for g in &mut self.glass {
            g.on = false;
            ShowWindow(g.hwnd, SW_HIDE);
        }
        (self.open, self.speed, self.up, self.peek) = (0., 0., false, None);
        let mut s = SHARED.lock().unwrap();
        (s.out, s.listen, s.player) = (false, false, false);
        drop(s);
        self.player.restore();
        start::CATCH.store(false, std::sync::atomic::Ordering::Relaxed);
        self.centre.restore();
        self.panel.sheet.open = false;
        ShowWindow(self.panel.window(), SW_HIDE);
        let t = tray();
        opacity(t, None);
        if !t.is_null() {
            ShowWindowAsync(t, SW_SHOWNOACTIVATE);
        }
        free_row(false);
    }
    /// The dock over a picture, without touching the desktop.
    pub unsafe fn preview(&mut self, frame: &Frame, s: f32, programs: &[Program]) -> Vec<(POINT, i32, Vec<u32>)> {
        let m = rect(frame.x, frame.y, frame.w, frame.h);
        self.survey(m, POINT { x: 0, y: 0 });
        self.next.programs = programs[..7].to_vec();
        self.next.programs[1].windows = vec![1];
        self.next.programs[3].windows = vec![2];
        self.next.active = 1;
        self.up = true;
        let mut look = self.next.clone();
        look.net = Net::Wifi(4);
        look.volume = Some((0.6, false));
        look.battery = Some((0.87, false));
        (look.time, look.date, look.language) = ("10:09".into(), "Mon, 28 Dec".into(), "EN".into());
        look.warm = vec![(Spot::App(2), 1.)];
        look.media = Data::sample().media;
        SHARED.lock().unwrap().wave = music::SAMPLE;
        self.arrange(look.clone(), m, s, frame, false);
        for g in &mut self.glass[..LABEL] {
            g.compose(frame, false, true);
        }
        let labelled = self.loud > Instant::now(); // the scene with the volume shows the keys too
        if labelled {
            (self.hover, self.since, self.tool) = (Some(Spot::Music), Instant::now() - Duration::from_secs(1), Some(control::Hit::Toggle));
            self.glass[LABEL].on = true; // so that no window comes up
        }
        self.arrange(look, m, s, frame, false); // in the right ink
        self.glass[..if labelled { LABEL + 1 } else { LABEL }]
            .iter_mut()
            .filter_map(|g| {
                let pos = g.pos;
                g.compose(frame, false, true).map(|c| (pos, c.w, c.pixels().to_vec()))
            })
            .collect()
    }
}
/// A second process that outlives a crash or Task Manager and puts the taskbar back.
pub unsafe fn guard(pid: u32) {
    let p = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if p.is_null() {
        return;
    }
    WaitForSingleObject(p, INFINITE);
    let mut code = 0;
    GetExitCodeProcess(p, &mut code);
    CloseHandle(p);
    if code != 0 && FindWindowW(CLASS, null()).is_null() {
        Bar::new().restore();
    }
}
#[test]
fn shows_by_one_rule() {
    // covered, fullscreen, edge, up, over
    assert!(wanted(false, false, false, false, false), "free desktop: always");
    assert!(!wanted(true, false, false, false, true), "passing near the bottom of a program");
    assert!(wanted(true, false, true, false, true), "edge touched");
    assert!(wanted(true, false, false, true, true), "still on the bar");
    assert!(!wanted(true, false, false, true, false), "left it");
    assert!(!wanted(true, true, true, true, true), "never over a game or a film");
}
#[test]
fn places_do_not_overlap() {
    let look = Look { icon: 44., battery: Some((1., true)), programs: vec![Program::default(); 5], media: Data::sample().media, ..Default::default() };
    for (spots, width) in [look.dock(), look.status()] {
        assert!(spots.windows(2).all(|p| p[0].1 + p[0].2 <= p[1].1));
        let last = spots.last().unwrap();
        assert!(last.1 + last.2 < width);
    }
}
#[test]
#[ignore = "timing, run by hand"]
fn speed() {
    unsafe {
        let mut token = 0;
        let input = GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() };
        GdiplusStartup(&mut token, &input, null_mut());
        let f = Frame { px: (0..1920 * 1080u32).map(|i| i | 0xff000000).collect(), w: 1920, h: 1080, x: 0, y: 0 };
        let mut b = Bar::new();
        let program = Program { tile: Arc::new(vec![0xff336699; (shell::TILE * shell::TILE) as usize]), ..Default::default() };
        let look = Look { icon: 44., programs: vec![program; 7], warm: vec![(Spot::App(1), 0.5)], ..Default::default() };
        let (w, h) = (look.dock().1, HEIGHT);
        let g = &mut b.glass[DOCK];
        g.scale = 1.25;
        g.lens = Lens::new(w, h, EDGE, 1.25, RADIUS);
        let mut ms = [0f64; 3];
        for _ in 0..100 {
            let t = Instant::now();
            g.layer = vec![0; (g.lens.w * g.lens.h) as usize];
            Paint::new(&mut g.layer, g.lens.w, g.lens.h, 1.25, EDGE).dock(&look);
            ms[0] += t.elapsed().as_secs_f64() * 10.;
            let t = Instant::now();
            let mut c = f.crop(g.pos, g.lens.bw, g.lens.bh);
            blur(&mut c, g.lens.bw as _, g.lens.bh as _, 15);
            ms[1] += t.elapsed().as_secs_f64() * 10.;
            let t = Instant::now();
            g.compose(&f, false, true);
            ms[2] += t.elapsed().as_secs_f64() * 10.;
        }
        let look = Look { media: Data::sample().media, wave: music::SAMPLE, ..look };
        let plain = b.glass[DOCK].layer.clone();
        let g = &mut b.glass[DOCK];
        let t = Instant::now();
        for _ in 0..100 {
            g.layer.copy_from_slice(&plain);
            Paint::new(&mut g.layer, g.lens.w, g.lens.h, 1.25, EDGE).music(&look);
            g.compose(&f, false, true);
        }
        println!("wave {:.2} ms", t.elapsed().as_secs_f64() * 10.);
        println!("paint {:.2} ms, blur {:.2} ms, all of compose {:.2} ms", ms[0], ms[1], ms[2]);
    }
}
