//! Everything the widgets show: wallpaper pixels, media session, weather, load.
use super::*;
use shell::{Net, Program};
use windows::{
    Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    Storage::Streams::DataReader,
};

#[derive(Default)]
pub struct Shared {
    pub frame: Option<Arc<Frame>>,
    pub strip: Option<Arc<Frame>>, // behind the taskbar
    pub home: Option<RECT>,        // where the dock and its labels are
    pub panels: Option<RECT>, // around the open panels, screen px
    pub out: bool,                 // it shows, or is about to
    pub again: bool,               // send the strip even if it is the same
    pub programs: Vec<Program>,
    pub apps: Arc<Vec<Program>>, // everything installed
    pub machine: Option<control::State>, // volume, brightness, radios
    pub net: Net,
    pub media: Option<MediaInfo>,
    pub listen: bool, // somebody looks at the wave
    pub wave: music::Wave,
    pub rows: (lists::Page, Vec<lists::Row>), // of the open list
    pub player: bool, // it is open
    pub lyrics: bool, // the user wants them
    pub words: Option<Arc<music::Words>>,
    pub weather: Option<Option<Forecast>>, // Some(None) reports a failed fetch
    pub place: Option<Place>,
    pub windows: Vec<isize>, // widgets
    pub seen: Vec<bool>,     // same order
}
pub static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(Default::default);

#[derive(Default)]
pub struct Data {
    pub now: SYSTEMTIME,
    pub media: Option<MediaInfo>,
    pub weather: Option<Forecast>,
    pub weather_error: bool,
    pub place: Option<Place>,
    pub editing: Option<String>,
    pub stats: Stats,
    pub tasks: tasks::Tasks,
    pub timer: tasks::Timer,
}
impl Data {
    pub fn sample() -> Self {
        let mut now: SYSTEMTIME = unsafe { zeroed() };
        (now.wYear, now.wMonth, now.wDay) = (2026, 12, 28);
        (now.wHour, now.wMinute, now.wSecond) = (10, 9, 36);
        Data {
            now,
            media: Some(MediaInfo {
                app: String::new(),
                title: "Liquid Dreams".into(),
                artist: "Glass Garden".into(),
                art: Arc::new(vec![]),
                tile: Arc::new(vec![]),
                colours: Some([0xffd02860, 0xfff09030]),
                seek: true,
                playing: true,
                length: 214.,
                at: 83.,
                stamp: unix_now(),
            }),
            weather: Some(Forecast { now: 21., high: 24., low: 15., code: 2, day: true }),
            place: Some(Place { name: "London".into(), at: None }),
            stats: Stats { cpu: 0.34, ram: 0.76, disk: 0.58, battery: Some((0.87, false)) },
            tasks: tasks::Tasks::sample(tasks::seconds(&now)),
            timer: tasks::Timer::sample(),
            ..Default::default()
        }
    }
}

// ---------- wallpaper ----------
#[derive(Default)]
pub struct Frame {
    pub px: Vec<u32>,
    pub w: i32,
    pub h: i32,
    pub x: i32,
    pub y: i32,
}
impl Frame {
    pub fn crop(&self, at: POINT, w: i32, h: i32) -> Vec<u32> {
        if self.px.is_empty() {
            return vec![0x283040; (w * h) as usize];
        }
        let mut out = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            let row = ((at.y - self.y + y).clamp(0, self.h - 1) * self.w) as usize;
            let left = at.x - self.x;
            if left >= 0 && left + w <= self.w {
                out.extend_from_slice(&self.px[row + left as usize..][..w as usize]);
                continue;
            }
            out.extend((0..w).map(|x| self.px[row + (at.x - self.x + x).clamp(0, self.w - 1) as usize]));
        }
        out
    }
}
/// The window hosting desktop icons, and an animated wallpaper behind it if one runs.
pub fn desktop() -> (HWND, HWND) {
    unsafe extern "system" fn find(h: HWND, out: LPARAM) -> i32 {
        if FindWindowExW(h, null_mut(), w!("SHELLDLL_DefView"), null()).is_null() {
            return 1;
        }
        *(out as *mut HWND) = h;
        0
    }
    unsafe {
        let mut host: HWND = null_mut();
        EnumWindows(Some(find), (&mut host as *mut HWND) as LPARAM);
        let mut wall = null_mut();
        if !host.is_null() {
            wall = FindWindowExW(null_mut(), host, w!("WorkerW"), null());
            let child = if wall.is_null() { wall } else { GetWindow(wall, GW_CHILD) };
            if child.is_null() || IsWindowVisible(wall) == 0 || IsWindowVisible(child) == 0 {
                wall = null_mut();
            }
        }
        (host, wall)
    }
}
/// The icons of the desktop, when they lie in a window of their own over an animated wallpaper.
#[derive(Default)]
struct Icons {
    buf: Option<Canvas>,
    px: Vec<(u32, u32)>, // where on the wallpaper, and the colour: most of it is empty
    age: u32,
}
impl Icons {
    /// Our widgets are windows of their own, so they are not in the picture.
    unsafe fn read(&mut self, host: HWND, over: RECT, parts: &[RECT]) {
        self.px.clear();
        let mut r = zeroed();
        if host.is_null() || IsWindowVisible(host) == 0 || GetWindowRect(host, &mut r) == 0 {
            return;
        }
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return;
        }
        if self.buf.as_ref().is_none_or(|c| (c.w, c.h) != (w, h)) {
            self.buf = Some(Canvas::new(w, h));
        }
        let c = self.buf.as_mut().unwrap();
        let dc = GetDC(host);
        let ok = BitBlt(c.dc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
        ReleaseDC(host, dc);
        if ok != 0 {
            let at = POINT { x: r.left - over.left, y: r.top - over.top };
            self.px = sparse(c.pixels(), w, at, over.right - over.left, parts);
        }
    }
}
/// The pixels in the parts of the wallpaper, W wide, that are not empty. Nothing if the layer is
/// solid: then it is a wallpaper and not icons.
fn sparse(px: &[u32], w: i32, at: POINT, wide: i32, parts: &[RECT]) -> Vec<(u32, u32)> {
    let (mut out, mut solid, mut all) = (vec![], 0, 0);
    let h = px.len() as i32 / w;
    for p in parts {
        let (x0, x1) = (p.left.max(at.x), p.right.min(at.x + w));
        for y in p.top.max(at.y)..p.bottom.min(at.y + h) {
            if x0 < x1 {
                let row = &px[((y - at.y) * w + x0 - at.x) as usize..][..(x1 - x0) as usize];
                all += row.len();
                for (&p, x) in row.iter().zip(x0..).filter(|(p, _)| **p >> 24 != 0) {
                    solid += (p >> 24 == 255) as usize;
                    out.push(((y * wide + x) as u32, p));
                }
            }
        }
    }
    if solid > all * 9 / 10 { vec![] } else { out }
}
/// What of the wallpaper is looked at, in its own coordinates: no two of them overlap.
fn parts(mut all: Vec<RECT>, at: POINT, w: i32, h: i32) -> Vec<RECT> {
    let mut out: Vec<RECT> = vec![];
    while let Some(r) = all.pop() {
        let r = RECT { left: r.left.max(at.x), top: r.top.max(at.y), right: r.right.min(at.x + w), bottom: r.bottom.min(at.y + h) };
        if r.left >= r.right || r.top >= r.bottom {
            continue;
        }
        match out.iter().position(|o| meet(o, &r)) {
            Some(i) => all.push(union(out.swap_remove(i), r)),
            None => out.push(r),
        }
    }
    out.iter().map(|r| rect(r.left - at.x, r.top - at.y, r.right - r.left, r.bottom - r.top)).collect()
}
/// The rows of the parts in a picture W wide.
fn rows(parts: &[RECT], w: i32) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    parts.iter().flat_map(move |p| (p.top..p.bottom).map(move |y| (y * w + p.left) as usize..(y * w + p.right) as usize))
}
#[test]
fn parts_do_not_overlap() {
    let p = parts(vec![rect(0, 0, 10, 10), rect(50, 0, 10, 10), rect(5, 5, 10, 10), rect(90, 90, 99, 99), rect(-9, 0, 5, 5)], POINT { x: 0, y: 0 }, 100, 100);
    let mut got: Vec<_> = p.iter().map(|r| (r.left, r.top, r.right, r.bottom)).collect();
    got.sort();
    assert_eq!(got, [(0, 0, 15, 15), (50, 0, 60, 10), (90, 90, 100, 100)]);
    assert_eq!(rows(&[rect(1, 1, 2, 2)], 4).collect::<Vec<_>>(), [5..7, 9..11]);
}
/// Whether a plain copy of an animated wallpaper shows what goes on. It costs a fraction of
/// PrintWindow, but some wallpapers stand still or stay black in it.
#[derive(Default)]
struct Trust {
    cheap: bool,
    age: u32,
    copy: Vec<u32>, // both ways at the last check, a few pixels
    print: Vec<u32>,
}
impl Trust {
    fn check(&mut self, copy: Vec<u32>, print: Vec<u32>) {
        let off = |a: u32, b: u32| (0..3).map(|i| ((a >> (i * 8)) as u8).abs_diff((b >> (i * 8)) as u8) as usize).sum::<usize>();
        let near = copy.iter().zip(&print).map(|(a, b)| off(*a, *b)).sum::<usize>() <= copy.len() * 3 * 16;
        let known = self.copy.len() == copy.len();
        let (moves, stands) = (known && copy != self.copy, known && copy == self.copy && print != self.print);
        self.cheap = near && !stands && (moves || self.cheap);
        (self.copy, self.print) = (copy, print);
    }
}
#[test]
fn trusts_what_moves() {
    let (mut t, p) = (Trust::default(), |v: u32| vec![v; 9]);
    t.check(p(1), p(1));
    assert!(!t.cheap, "not seen to move yet");
    t.check(p(2), p(3));
    assert!(t.cheap);
    t.check(p(2), p(3));
    assert!(t.cheap, "a wallpaper at rest");
    t.check(p(2), p(4));
    assert!(!t.cheap, "stands still while the wallpaper moves");
    t.check(p(0), p(0xffffff));
    assert!(!t.cheap, "black");
}
#[test]
fn icons_keep_their_place() {
    let px = [0, 0xff112233, 0, 0x80404040];
    let all = [rect(0, 0, 3, 2)];
    assert_eq!(sparse(&px, 2, POINT { x: 1, y: 0 }, 3, &all), [(2, 0xff112233), (5, 0x80404040)]);
    assert_eq!(sparse(&px, 2, POINT { x: 1, y: 0 }, 3, &[rect(0, 0, 3, 1)]), [(2, 0xff112233)]);
    assert_eq!(sparse(&px, 2, POINT { x: 2, y: 0 }, 3, &all), [], "outside");
    assert_eq!(sparse(&[0xff000000; 4], 2, POINT { x: 0, y: 0 }, 2, &[rect(0, 0, 2, 2)]), [], "a wallpaper");
}
/// Reads the wallpaper and the icons, never the screen: other windows cannot leak into the glass.
#[derive(Default)]
struct Wall {
    buf: Option<Canvas>,
    icons: Icons,
    trust: Trust,
    at: POINT,
    parts: Vec<RECT>, // what is up to date in the picture
}
impl Wall {
    fn grab(&mut self, looked: Vec<RECT>) -> Option<&mut Canvas> {
        unsafe {
            let (host, wall) = desktop();
            let source = if wall.is_null() { FindWindowW(w!("Progman"), null()) } else { wall };
            let mut r = zeroed();
            if source.is_null() || GetWindowRect(source, &mut r) == 0 {
                return None;
            }
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w <= 0 || h <= 0 {
                return None;
            }
            let at = POINT { x: r.left, y: r.top };
            let new = self.buf.as_ref().is_none_or(|c| (c.w, c.h) != (w, h));
            if new {
                self.buf = Some(Canvas::new(w, h));
                self.trust = Trust::default();
            }
            let parts = if new { vec![rect(0, 0, w, h)] } else { parts(looked, at, w, h) };
            let same = parts.len() == self.parts.len() && parts.iter().zip(&self.parts).all(|(a, b)| EqualRect(a, b) != 0);
            if !same {
                self.trust.copy.clear(); // other places are no movement
            }
            let c = self.buf.as_mut().unwrap();
            let few = |c: &mut Canvas| -> Vec<u32> {
                let px = c.pixels();
                rows(&parts, w).step_by(7).flat_map(|r| px[r].iter().step_by(31).copied()).collect()
            };
            let check = !wall.is_null() && self.trust.age.is_multiple_of(64);
            self.trust.age = self.trust.age.wrapping_add(1);
            let mut done = false;
            if check || self.trust.cheap || wall.is_null() {
                let dc = GetDC(source);
                done = parts.iter().all(|p| BitBlt(c.dc, p.left, p.top, p.right - p.left, p.bottom - p.top, dc, p.left, p.top, SRCCOPY) != 0);
                ReleaseDC(source, dc);
            }
            if check || !done && !wall.is_null() {
                let copy = if check { few(c) } else { vec![] };
                // 2 is PW_RENDERFULLCONTENT: asks DWM for GPU-drawn frames.
                let printed = PrintWindow(wall, c.dc, 2) != 0;
                if check && printed {
                    self.trust.check(copy, few(c));
                }
                done |= printed;
            }
            if !done {
                return None;
            }
            if host != source {
                if self.icons.age.is_multiple_of(12) || !same {
                    self.icons.read(host, r, &parts); // they change seldom
                }
                self.icons.age = self.icons.age.wrapping_add(1);
                let px = c.pixels();
                for &(i, p) in &self.icons.px {
                    if let Some(o) = px.get_mut(i as usize) {
                        *o = lens::over(p, *o);
                    }
                }
            }
            (self.at, self.parts) = (at, parts);
            Some(c)
        }
    }
}
pub fn capture() -> Option<Frame> {
    let mut wall = Wall::default();
    let (px, w, h) = wall.grab(vec![]).map(|c| (c.pixels().to_vec(), c.w, c.h))?;
    Some(Frame { px, w, h, x: wall.at.x, y: wall.at.y })
}
fn windows_of() -> Vec<isize> {
    SHARED.lock().unwrap().windows.clone()
}
/// Which widgets show between other windows: a 3 by 3 probe each.
fn visible() -> Vec<bool> {
    let shows = |h: HWND| unsafe {
        let mut r = zeroed();
        IsWindowVisible(h) != 0
            && GetWindowRect(h, &mut r) != 0
            && (0..9).any(|i| {
                let x = r.left + (r.right - r.left) * (i % 3 * 3 + 2) / 10;
                let y = r.top + (r.bottom - r.top) * (i / 3 * 3 + 2) / 10;
                GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) == h
            })
    };
    windows_of().into_iter().map(|h| shows(h as HWND)).collect()
}
/// App windows behind the dock, topmost first, down to one that hides all the rest.
fn behind(strip: RECT) -> (Vec<(HWND, RECT)>, bool) {
    let mut out = vec![];
    unsafe {
        let host = desktop().0;
        let mut h = GetTopWindow(null_mut());
        while out.len() < 4 {
            if h.is_null() || h == host {
                break;
            }
            let this = h;
            h = GetWindow(h, GW_HWNDNEXT);
            let h = this;
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == GetCurrentProcessId() {
                continue;
            }
            let style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            if IsWindowVisible(h) == 0 || IsIconic(h) != 0 || style & WS_EX_TRANSPARENT != 0 || IsHungAppWindow(h) != 0 {
                continue;
            }
            let (mut hidden, mut r): (u32, RECT) = (0, zeroed());
            DwmGetWindowAttribute(h, DWMWA_CLOAKED as _, (&mut hidden as *mut u32).cast(), 4);
            let ok = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as _, (&mut r as *mut RECT).cast(), 16);
            let apart = r.left >= strip.right || r.right <= strip.left || r.top >= strip.bottom || r.bottom <= strip.top;
            if hidden != 0 || ok != 0 || apart {
                continue;
            }
            out.push((h, r));
            let all = r.left <= strip.left && r.right >= strip.right && r.top <= strip.top && r.bottom >= strip.bottom;
            if all && style & WS_EX_LAYERED == 0 {
                return (out, true);
            }
        }
    }
    (out, false)
}
/// Paints those windows over the wallpaper strip. Reads the windows themselves, because a
/// screen copy would contain the taskbar's own icons.
fn overlay(strip: &mut Frame, windows: &[(HWND, RECT)], buf: &mut Option<Canvas>) {
    for &(h, r) in windows.iter().rev() {
        unsafe {
            let mut full = zeroed();
            if GetWindowRect(h, &mut full) == 0 {
                continue;
            }
            let (w, t) = (full.right - full.left, full.bottom - full.top);
            if w <= 0 || t <= 0 {
                continue;
            }
            if buf.as_ref().is_none_or(|c| (c.w, c.h) != (w, t)) {
                *buf = Some(Canvas::new(w, t));
            }
            let c = buf.as_mut().unwrap();
            if PrintWindow(h, c.dc, 2) == 0 {
                continue;
            }
            let px = c.pixels();
            let (x0, x1) = (r.left.max(strip.x).max(full.left), r.right.min(strip.x + strip.w).min(full.right));
            for y in r.top.max(strip.y).max(full.top)..r.bottom.min(strip.y + strip.h).min(full.bottom) {
                if x0 < x1 {
                    let from = ((y - full.top) * w + x0 - full.left) as usize;
                    let to = ((y - strip.y) * strip.w + x0 - strip.x) as usize;
                    let n = (x1 - x0) as usize;
                    strip.px[to..to + n].copy_from_slice(&px[from..from + n]);
                }
            }
        }
    }
}
pub fn union(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}
pub fn watch_wallpaper(ui: u32) {
    let (mut wall, mut app) = (Wall::default(), None);
    // The UI holds at most two frames, so one of four is always free for reuse.
    let mut pool: [Arc<Frame>; 4] = Default::default();
    let mut last = Arc::new(Frame::default());
    let (mut newest, mut same) = (0, 0);
    loop {
        let start = Instant::now();
        let seen = visible();
        let mut s = SHARED.lock().unwrap();
        let mut changed = s.seen != seen;
        s.seen = seen.clone();
        if std::mem::take(&mut s.again) {
            last = Arc::default();
        }
        let (home, panels) = (s.home.filter(|_| s.out), s.panels);
        let bar = home.is_some() || panels.is_some();
        drop(s);
        let widgets = seen.iter().any(|&s| s);
        let area = home.into_iter().chain(panels).reduce(union).unwrap_or(rect(0, 0, 1, 1));
        let (windows, covered) = if bar { behind(area) } else { (vec![], false) };
        if widgets || (bar && !covered) {
            let mut looked: Vec<RECT> = vec![];
            for (h, _) in windows_of().into_iter().zip(&seen).filter(|(_, &on)| on) {
                let mut r = unsafe { zeroed() };
                if unsafe { GetWindowRect(h as HWND, &mut r) } != 0 {
                    looked.push(r);
                }
            }
            if bar && !covered {
                looked.push(area);
            }
            if wall.grab(looked).is_some() {
                let (c, x, y) = (wall.buf.as_mut().unwrap(), wall.at.x, wall.at.y);
                let (w, h) = (c.w, c.h);
                let px = &*c.pixels();
                let fits = |f: &Frame| (f.x, f.y, f.w, f.h) == (x, y, w, h);
                let old = &pool[newest];
                if !fits(old) || rows(&wall.parts, w).any(|r| old.px[r.clone()] != px[r]) {
                    let free = (0..4).find(|&i| i != newest && Arc::get_mut(&mut pool[i]).is_some());
                    if let Some(i) = free {
                        let f = Arc::get_mut(&mut pool[i]).unwrap();
                        if fits(f) {
                            rows(&wall.parts, w).for_each(|r| f.px[r.clone()].copy_from_slice(&px[r]));
                        } else {
                            *f = Frame { px: px.to_vec(), w, h, x, y };
                        }
                        newest = i;
                        SHARED.lock().unwrap().frame = Some(pool[i].clone());
                        changed = true;
                    }
                }
            }
        }
        if bar {
            let (w, h) = (area.right - area.left, area.bottom - area.top);
            let at = POINT { x: area.left, y: area.top };
            let mut strip = Frame { px: pool[newest].crop(at, w, h), w, h, x: at.x, y: at.y };
            overlay(&mut strip, &windows, &mut app);
            if (strip.x, strip.y, strip.w, strip.h) != (last.x, last.y, last.w, last.h) || strip.px != last.px {
                last = Arc::new(strip);
                SHARED.lock().unwrap().strip = Some(last.clone());
                changed = true;
            }
        }
        same = if changed { 0 } else { same + 1 };
        if changed {
            unsafe { PostThreadMessageW(ui, NEW_FRAME, 0, 0) };
        }
        // 12 fps while the wallpaper moves: behind blurred glass more is not worth its load.
        // An open panel gets 25, slow checks otherwise.
        let pause = match (bar || widgets, same) {
            (false, _) => 100,
            _ if panels.is_some() => 40,
            (_, 9..) => 150,
            _ => 83,
        };
        thread::sleep(Duration::from_millis(pause).saturating_sub(start.elapsed()).max(Duration::from_millis(5)));
    }
}

// ---------- load ----------
#[derive(Default)]
pub struct Stats {
    pub cpu: f32,
    pub ram: f32,
    pub disk: f32,
    pub battery: Option<(f32, bool)>,
}
impl Stats {
    /// prev: idle and total time at the last reading, and the calm load made of all of them.
    pub fn read(prev: &mut (u64, u64, f32)) -> Self {
        unsafe {
            let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
            let (mut idle, mut kernel, mut user) = (zeroed(), zeroed(), zeroed());
            GetSystemTimes(&mut idle, &mut kernel, &mut user);
            let (idle, total) = (n(idle), n(kernel) + n(user)); // kernel time includes idle
            *prev = calm(*prev, idle, total);
            let mut mem = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..zeroed() };
            GlobalMemoryStatusEx(&mut mem);
            let (mut free, mut size) = (0, 0);
            GetDiskFreeSpaceExW(null(), null_mut(), &mut size, &mut free);
            let system = wide(&std::env::var("SystemDrive").map(|d| d + "\\").unwrap_or("C:\\".into()));
            GetDiskFreeSpaceExW(system.as_ptr(), null_mut(), &mut size, &mut free);
            let mut p: SYSTEM_POWER_STATUS = zeroed();
            GetSystemPowerStatus(&mut p);
            let has = p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100;
            Stats {
                cpu: prev.2,
                ram: mem.dwMemoryLoad as f32 / 100.,
                disk: if size == 0 { 0. } else { 1. - free as f32 / size as f32 },
                battery: has.then_some((p.BatteryLifePercent as f32 / 100., p.ACLineStatus == 1)),
            }
        }
    }
}

/// A burst of one second moves the load only a little, lasting work shows within ten.
fn calm(prev: (u64, u64, f32), idle: u64, total: u64) -> (u64, u64, f32) {
    let (di, dt) = (idle.wrapping_sub(prev.0), total.wrapping_sub(prev.1));
    if dt < 5_000_000 {
        return prev; // under half a second: too short to mean anything
    }
    let now = 1. - (di as f32 / dt as f32).min(1.);
    // The very first reading is the average since the start of Windows.
    let load = if prev.1 == 0 { now } else { prev.2 + (now - prev.2) * 0.15 };
    (idle, total, load)
}
#[test]
fn load_is_calm() {
    const S: u64 = 120_000_000; // a second on twelve cores
    let run = |p: (u64, u64, f32), busy: f64| calm(p, p.0 + (S as f64 * (1. - busy)) as u64, p.1 + S);
    let quiet = (S * 92, S * 100, 0.08);
    let burst = run(quiet, 0.67);
    assert!(burst.2 > 0.1 && burst.2 < 0.2, "{}", burst.2);
    let work = (0..10).fold(quiet, |p, _| run(p, 0.67));
    assert!(work.2 > 0.5, "{}", work.2);
    assert_eq!(calm(quiet, quiet.0, quiet.1 + 1000), quiet);
}

// ---------- media ----------
#[derive(Clone, Copy)]
pub enum MediaKey {
    Previous,
    Toggle,
    Next,
    Seek(f64), // seconds from the start
}
#[derive(Clone, PartialEq)]
pub struct MediaInfo {
    pub app: String, // the player, as Windows names it
    pub title: String,
    pub artist: String,
    pub art: Arc<Vec<u8>>,
    pub tile: Arc<Vec<u32>>, // the same, ready to draw; empty without a cover
    pub colours: Option<[u32; 2]>, // of the cover
    pub seek: bool,          // the player lets others move it
    pub playing: bool,
    pub length: f64,
    pub at: f64,
    pub stamp: f64, // unix time at which "at" was true
}
impl MediaInfo {
    /// Players report the position rarely, so run the clock forward ourselves.
    pub fn position(&self) -> f64 {
        self.at + if self.playing { (unix_now() - self.stamp).max(0.) } else { 0. }
    }
}
fn unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}
pub fn watch_media(ui: u32, keys: Receiver<MediaKey>) {
    let mut manager = None;
    let mut last: Option<MediaInfo> = None;
    let mut key = None;
    let mut gone = false;
    loop {
        if manager.is_none() {
            manager = Manager::RequestAsync().and_then(|r| r.get()).ok();
        }
        let info = manager.as_ref().and_then(|m| media(m, key.take(), last.as_ref()).ok());
        // Between two songs some players are away for a moment.
        let blink = info.is_none() && last.is_some() && !gone;
        gone = info.is_none();
        if !blink && info != last {
            last = info;
            SHARED.lock().unwrap().media = last.clone();
            unsafe { PostThreadMessageW(ui, NEW_DATA, 0, 0) };
        }
        key = match keys.recv_timeout(Duration::from_millis(700)) {
            Ok(k) => Some(k),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => return,
        };
    }
}
fn media(m: &Manager, key: Option<MediaKey>, last: Option<&MediaInfo>) -> windows::core::Result<MediaInfo> {
    let s = m.GetCurrentSession()?;
    if let Some(k) = key {
        // A player that refuses is still there to be shown.
        let _ = (|| match k {
            MediaKey::Previous => s.TrySkipPreviousAsync()?.get(),
            MediaKey::Toggle => s.TryTogglePlayPauseAsync()?.get(),
            MediaKey::Next => s.TrySkipNextAsync()?.get(),
            MediaKey::Seek(to) => {
                let start = s.GetTimelineProperties()?.StartTime()?.Duration;
                s.TryChangePlaybackPositionAsync(start + (to * 1e7) as i64)?.get()
            }
        })();
        thread::sleep(Duration::from_millis(150)); // let the player publish its new state
    }
    let p = s.TryGetMediaPropertiesAsync()?.get()?;
    let (mut raw, mut artist) = (p.Title()?.to_string(), p.Artist()?.to_string());
    let app = s.SourceAppUserModelId()?.to_string();
    let t = s.GetTimelineProperties()?;
    let ticks = t.EndTime()?.Duration - t.StartTime()?.Duration;
    let mut found = vec![];
    if raw.trim().is_empty() {
        // Media Player at times tells only the length: enough to know the song, once.
        match last.filter(|l| l.app == app && l.length == ticks as f64 / 1e7) {
            Some(l) => (raw, artist) = (l.title.clone(), l.artist.clone()),
            None if ticks > 0 => (raw, artist, found) = shell::by_length(ticks).unwrap_or_default(),
            None => (),
        }
    }
    let title = named(raw.clone());
    let same = last.filter(|l| l.title == title && l.artist == artist);
    let known = same.filter(|l| !l.art.is_empty());
    let (art, tile) = match known {
        Some(l) => (l.art.clone(), l.tile.clone()),
        None => {
            let mut art = cover(&p).ok().filter(|a| !a.is_empty()).unwrap_or(found);
            // The player may still send it later, but the files are searched once.
            if art.is_empty() && same.is_none() && !raw.trim().is_empty() {
                art = shell::cover(&raw, &artist).unwrap_or_default();
            }
            let tile = paint::cover(&art);
            (Arc::new(art), Arc::new(tile))
        }
    };
    let colours = known.map_or_else(|| (!tile.is_empty()).then(|| lens::palette(&tile)), |l| l.colours);
    let info = s.GetPlaybackInfo()?;
    let updated = t.LastUpdatedTime()?.UniversalTime as f64 / 1e7 - 11_644_473_600.;
    let sec = |d: windows::Foundation::TimeSpan| d.Duration as f64 / 1e7;
    Ok(MediaInfo {
        app,
        title,
        artist,
        art,
        tile,
        colours,
        seek: info.Controls()?.IsPlaybackPositionEnabled()?,
        playing: info.PlaybackStatus()? == Status::Playing,
        length: ticks as f64 / 1e7,
        at: sec(t.Position()?) - sec(t.StartTime()?),
        stamp: if updated > 0. { updated } else { unix_now() }, // some players never set it
    })
}
/// Some players and private browser windows play without telling what.
fn named(title: String) -> String {
    if title.trim().is_empty() { tr("Untitled", "Без названия").into() } else { title }
}
#[test]
fn everything_that_plays_has_a_name() {
    assert!(!named(" ".into()).trim().is_empty());
    assert_eq!(named("Song".into()), "Song");
}
fn cover(
    p: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> windows::core::Result<Vec<u8>> {
    let stream = p.Thumbnail()?.OpenReadAsync()?.get()?;
    let size = stream.Size()?.min(8 << 20) as u32;
    let reader = DataReader::CreateDataReader(&stream)?;
    let got = reader.LoadAsync(size)?.get()?;
    let mut bytes = vec![0; got as usize];
    reader.ReadBytes(&mut bytes)?;
    Ok(bytes)
}

#[test]
#[ignore = "reads this computer"]
fn reads_the_player() {
    unsafe {
        let (mut t, input) = (0, GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() });
        GdiplusStartup(&mut t, &input, null_mut());
    }
    let m = Manager::RequestAsync().unwrap().get().unwrap();
    match media(&m, None, None) {
        Ok(i) => {
            println!("has a name {}, colours {:x?}, on glass {:x?}", !i.title.is_empty(), i.colours, i.colours.map(|c| lens::shades(c, false)));
            println!("playing {} seek {} length {:.0} at {:.0} cover {} tile {}", i.playing, i.seek, i.length, i.position(), i.art.len(), i.tile.len());
            let p = m.GetCurrentSession().unwrap().TryGetMediaPropertiesAsync().unwrap().get().unwrap();
            println!("cover error: {:?}", cover(&p).err());
        }
        Err(e) => println!("no player: {e}"),
    }
}

#[test]
#[ignore = "reads this computer; TITLE and ARTIST name a song on it"]
fn finds_the_cover() {
    unsafe {
        let (mut t, input) = (0, GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() });
        GdiplusStartup(&mut t, &input, null_mut());
    }
    let of = |k| std::env::var(k).unwrap_or_default();
    if let Ok(ticks) = of("TICKS").parse() {
        return println!("by length {:?}", shell::by_length(ticks).map(|s| (s.0, s.1, s.2.len())));
    }
    let t = Instant::now();
    let tile = paint::cover(&shell::cover(&of("TITLE"), &of("ARTIST")).unwrap_or_default());
    println!("cover {} in {} ms, colours {:x?}", tile.len(), t.elapsed().as_millis(), lens::palette(&tile));
}

// ---------- weather ----------
#[derive(Clone)]
pub struct Place {
    pub name: String,
    pub at: Option<(f64, f64)>,
}
pub struct Forecast {
    pub now: f64,
    pub high: f64,
    pub low: f64,
    pub code: u32,
    pub day: bool,
}
pub fn describe(code: u32) -> &'static str {
    match code {
        0 => tr("Clear", "Ясно"),
        1 => tr("Mostly clear", "Малооблачно"),
        2 => tr("Partly cloudy", "Облачно"),
        3 => tr("Overcast", "Пасмурно"),
        45..=48 => tr("Fog", "Туман"),
        51..=57 => tr("Drizzle", "Морось"),
        61..=67 | 80..=82 => tr("Rain", "Дождь"),
        71..=77 | 85 | 86 => tr("Snow", "Снег"),
        95.. => tr("Thunderstorm", "Гроза"),
        _ => "",
    }
}
/// Nothing is requested until the user has typed a city.
pub fn watch_weather(ui: u32, places: Receiver<Place>) {
    let mut place: Option<Place> = None;
    let mut wait = Duration::from_secs(3600);
    loop {
        match places.recv_timeout(wait) {
            Ok(p) => place = Some(p),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (),
            Err(_) => return,
        }
        let Some(p) = &mut place else { continue };
        let mut found = None;
        if p.at.is_none() {
            found = locate(&p.name);
            if let Some(f) = &found {
                *p = f.clone();
            }
        }
        let news = p.at.and_then(forecast);
        wait = Duration::from_secs(if news.is_some() { 900 } else { 60 });
        let mut s = SHARED.lock().unwrap();
        s.weather = Some(news);
        if found.is_some() {
            s.place = found;
        }
        drop(s);
        unsafe { PostThreadMessageW(ui, NEW_DATA, 0, 0) };
    }
}
/// curl ships with Windows 10 1803 and later: TLS and proxies without an HTTP crate.
pub fn get(url: &str) -> Option<String> {
    let curl = PathBuf::from(std::env::var_os("WINDIR")?).join("System32\\curl.exe");
    let out = Command::new(curl)
        .args(["-sSf", "--max-time", "15", "--proto", "=https", url])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
/// ponytail: field lookup for two flat, known replies; use serde_json if they grow.
fn field<'a>(json: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let part = &json[json.find(&format!("\"{section}\":"))?..];
    let tag = format!("\"{key}\":");
    let v = part[part.find(&tag)? + tag.len()..].trim_start_matches('[');
    match v.strip_prefix('"') {
        Some(s) => s.split('"').next(),
        None => v.split([',', '}', ']']).next(),
    }
}
pub fn escaped(s: &str) -> String {
    s.bytes().map(|b| format!("%{b:02X}")).collect()
}
fn locate(name: &str) -> Option<Place> {
    let q = escaped(name);
    let lang = tr("en", "ru");
    let j = get(&format!(
        "https://geocoding-api.open-meteo.com/v1/search?count=1&language={lang}&name={q}"
    ))?;
    let f = |k| field(&j, "results", k);
    Some(Place {
        name: f("name")?.to_string(),
        at: Some((f("latitude")?.parse().ok()?, f("longitude")?.parse().ok()?)),
    })
}
fn forecast((lat, lon): (f64, f64)) -> Option<Forecast> {
    parse(&get(&format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&timezone=auto&forecast_days=1\
         &current=temperature_2m,weather_code,is_day&daily=temperature_2m_max,temperature_2m_min"
    ))?)
}
fn parse(j: &str) -> Option<Forecast> {
    let n = |s, k| field(j, s, k)?.parse::<f64>().ok();
    Some(Forecast {
        now: n("current", "temperature_2m")?,
        code: n("current", "weather_code")? as u32,
        day: n("current", "is_day")? > 0.,
        high: n("daily", "temperature_2m_max")?,
        low: n("daily", "temperature_2m_min")?,
    })
}
#[test]
fn weather_reply() {
    let f = parse(
        r#"{"current_units":{"temperature_2m":"C"},"current":{"time":"x","temperature_2m":-3.4,"weather_code":71,"is_day":0},
        "daily_units":{"temperature_2m_max":"C"},"daily":{"time":["x"],"temperature_2m_max":[1.5],"temperature_2m_min":[-9.0]}}"#,
    )
    .unwrap();
    assert_eq!((f.now, f.high, f.low, f.code, f.day), (-3.4, 1.5, -9., 71, false));
    assert!(parse("{}").is_none());
}
#[test]
#[ignore = "uses the network"]
fn weather_live() {
    let p = locate("São Paulo").unwrap();
    assert!((p.at.unwrap().0 + 23.5).abs() < 0.5);
    assert!(forecast(p.at.unwrap()).is_some());
}
/// What reading the wallpaper costs.
#[test]
#[ignore = "prints times, needs a desktop"]
fn grab_cost() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let mut wall = Wall::default();
    for (name, cheap) in [("print", false), ("copy", true)] {
        let t = Instant::now();
        for i in 1..=48 {
            (wall.trust.cheap, wall.trust.age) = (cheap, i);
            assert!(wall.grab(vec![rect(1100, 0, 700, 920), rect(560, 980, 1360, 100)]).is_some());
        }
        println!("{name}: {} us, {} icon pixels", t.elapsed().as_micros() / 48, wall.icons.px.len());
    }
}
/// What a widget costs beyond the glass itself.
#[test]
#[ignore = "prints times"]
fn compose_cost() {
    unsafe { GdiplusStartup(&mut 0, &GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() }, null_mut()) };
    let px = demo(1920, 1080, false);
    let mut f = Frame { px, w: 1920, h: 1080, x: 0, y: 0 };
    let mut app = App::new(channel().0, channel().0);
    app.data = Data::sample();
    let w = &mut app.widgets[2];
    w.rescale(1.25);
    w.repaint(&app.data);
    w.pos = POINT { x: 500, y: 300 };
    let t = Instant::now();
    for i in 0..60 {
        f.px[700 + 500 * 1920] = i;
        w.pos.x = 500 + (i % 2) as i32;
        assert!(w.compose(&f, false, false).is_some());
    }
    println!("compose wide: {} us", t.elapsed().as_micros() / 60);
    let t = Instant::now();
    (0..60).for_each(|_| w.repaint(&app.data));
    println!("repaint wide: {} us", t.elapsed().as_micros() / 60);
}
