//! Music in the dock: what the speakers play as five bars, and the player that opens from them.
use super::*;
use control::{Area, Hit, Order, PAD, WIDTH};
use windows::{
    core::Result as Win,
    Win32::{
        Media::Audio::*,
        System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED},
    },
};
pub const BARS: usize = 5;
pub type Wave = [f32; BARS]; // 0 to 1, low sounds first

// ---------- the sound ----------
/// Splits sound into five bands with four simple low-pass filters and keeps only how loud each is.
#[derive(Default)]
struct Ear {
    low: [f32; BARS - 1],
    top: Wave, // the loudest lately: quiet music dances too
    shown: Wave,
}
impl Ear {
    /// Loudness of each band.
    fn bands(&mut self, sound: impl Iterator<Item = f32>, rate: f32) -> Wave {
        let k = [120., 400., 1200., 4000.].map(|hz: f32| 1. - (-2. * PI * hz / rate).exp());
        let (mut sum, mut n) = ([0f32; BARS], 0);
        for x in sound {
            let mut below = 0.;
            for i in 0..BARS {
                let l = if i < BARS - 1 {
                    self.low[i] += (x - self.low[i]) * k[i];
                    self.low[i]
                } else {
                    x
                };
                sum[i] += (l - below) * (l - below);
                below = l;
            }
            n += 1;
        }
        sum.map(|s| (s / n.max(1) as f32).sqrt())
    }
    /// The bars after one more look, a thirtieth of a second later.
    fn show(&mut self, bands: Wave) -> Wave {
        let most = bands.iter().copied().fold(0.002, f32::max);
        for (i, b) in bands.into_iter().enumerate() {
            self.top[i] = (self.top[i] * 0.99).max(b).max(most * 0.05);
            let goal = (b / self.top[i]).powf(1.4);
            self.shown[i] += (goal - self.shown[i]) * if goal > self.shown[i] { 0.6 } else { 0.25 };
        }
        // Whole steps: the glass is not redrawn for less than half a pixel.
        self.shown.map(|v| (v * 40.).round() / 40.)
    }
}
/// Measures the speakers while the dock shows music that plays. Nothing is kept but the bars.
pub fn listen() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    loop {
        if SHARED.lock().unwrap().listen {
            let _ = unsafe { hear() };
            SHARED.lock().unwrap().wave = Wave::default();
        }
        thread::sleep(Duration::from_millis(250));
    }
}
/// Returns when nobody looks, and after two silent seconds: the sound may have moved to other speakers.
unsafe fn hear() -> Win<()> {
    let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let client: IAudioClient = all.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
    let format = client.GetMixFormat()?;
    let (rate, channels, bits) = ((*format).nSamplesPerSec as f32, (*format).nChannels as usize, (*format).wBitsPerSample);
    let ready = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 2_000_000, 0, format, None);
    CoTaskMemFree(Some(format as *const _));
    ready?;
    if bits != 32 || channels == 0 {
        return Ok(()); // Windows mixes in 32-bit floats; anything else is unknown
    }
    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    let (mut ear, mut quiet) = (Ear::default(), 0);
    let mut sound: Vec<f32> = vec![];
    while quiet < 60 && SHARED.lock().unwrap().listen {
        thread::sleep(Duration::from_millis(33));
        sound.clear();
        while capture.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags) = (null_mut(), 0, 0);
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                let all = std::slice::from_raw_parts(data as *const f32, frames as usize * channels);
                sound.extend(all.chunks_exact(channels).map(|c| c.iter().sum::<f32>() / channels as f32));
            }
            capture.ReleaseBuffer(frames)?;
        }
        quiet = if sound.iter().any(|v| v.abs() > 1e-5) { 0 } else { quiet + 1 };
        let bands = ear.bands(sound.iter().copied(), rate);
        SHARED.lock().unwrap().wave = ear.show(bands);
    }
    Ok(())
}

// ---------- the player ----------
pub const HIGH: f32 = 242.;
const WORDS: f32 = 52.; // two lines of lyrics
pub const ART: f32 = 84.;
pub fn layout(lyrics: bool) -> [(Hit, Area); 5] {
    let y = if lyrics { WORDS } else { 0. };
    let key = |n: f32| (WIDTH / 2. - 96. + n * 64., y + 156., 64., 44.);
    // The hand gets more of a line than the eye sees.
    let line = (PAD + 4., y + 114., WIDTH - PAD * 2. - 8., 24.);
    let loud = (PAD + 38., y + 204., WIDTH - PAD * 2. - 42., 24.);
    [(Hit::Seek, line), (Hit::Previous, key(0.)), (Hit::Toggle, key(1.)), (Hit::Next, key(2.)), (Hit::Loud, loud)]
}
pub struct Player {
    pub sheet: Sheet,
    pub media: Option<MediaInfo>,
    pub wave: Wave,
    pub hover: Option<Hit>,
    pub keys: Option<Sender<MediaKey>>,
    pub order: Option<Sender<Order>>,
    pub lyrics: bool,
    words: Option<Arc<Words>>,
    drag: Option<(Hit, f64)>, // the line under the finger and how far along it
    sought: Option<(Instant, f64)>, // players tell their new place late
    loud: Option<f32>,        // the player's own volume
    set: Instant,             // when we changed it: what was read before is old
    shown: (String, String),
    second: u32,                  // on screen
    since: Instant,
}
impl Player {
    pub fn new(sheet: Widget) -> Self {
        Self {
            sheet: Sheet::new(sheet, 3.5),
            media: None,
            wave: Wave::default(),
            hover: None,
            keys: None,
            order: None,
            lyrics: false,
            words: None,
            drag: None,
            sought: None,
            loud: None,
            set: Instant::now(),
            shown: Default::default(),
            second: 0,
            since: Instant::now(),
        }
    }
    pub fn window(&self) -> HWND {
        self.sheet.glass.hwnd
    }
    /// Opens or closes; the corner is the bottom left one.
    pub unsafe fn toggle(&mut self, corner: POINT, s: f32) {
        if self.sheet.open {
            self.sheet.open = false;
            return;
        }
        (self.hover, self.drag, self.sought, self.since) = (None, None, None, Instant::now());
        self.loud = None;
        let shared = SHARED.lock().unwrap();
        (self.media, self.lyrics, self.words) = (shared.media.clone(), shared.lyrics, shared.words.clone());
        drop(shared);
        self.fit(corner, s);
        self.sheet.still(self.sheet.glass.body());
        self.sheet.raise(tr("Player", "Плеер"), 0);
        self.paint();
        self.sheet.appear();
        self.sheet.focus();
    }
    fn high(&self) -> f32 {
        HIGH + if self.lyrics { WORDS } else { 0. }
    }
    fn fit(&mut self, corner: POINT, s: f32) {
        self.sheet.shape((WIDTH, self.high(), 28.), |_, h| POINT { x: corner.x, y: corner.y - h }, s);
    }
    pub fn live(&mut self, f: &Frame) {
        if self.sheet.live(f) {
            self.paint();
        }
    }
    fn paint(&mut self) {
        let layer = self.sheet.draw(|p| p.under(&[], self.high(), false));
        let marks = self.sheet.draw(|p| p.player(self));
        self.sheet.put(layer, &[], &[], &marks);
    }
    /// Where the song is, or is about to be.
    pub fn position(&self) -> f64 {
        let Some(m) = &self.media else { return 0. };
        let at = match (self.drag, self.sought) {
            (Some((Hit::Seek, v)), _) => v * m.length,
            (_, Some((t, v))) => v + if m.playing { t.elapsed().as_secs_f64() } else { 0. },
            _ => m.position(),
        };
        at.clamp(0., m.length.max(0.))
    }
    pub fn can_seek(&self) -> bool {
        self.media.as_ref().is_some_and(|m| m.seek && m.length > 0.)
    }
    pub fn volume(&self) -> Option<f32> {
        self.loud
    }
    fn loudness(&mut self, v: f32) {
        if self.loud.is_some() {
            (self.loud, self.set) = (Some(v.clamp(0., 1.)), Instant::now());
            if let Some(o) = &self.order {
                let _ = o.send(Order::Player(v.clamp(0., 1.)));
            }
        }
    }
    /// The wheel: the player's own volume. False if it has none to change.
    pub fn louder(&mut self, way: i32) -> bool {
        let Some(v) = self.loud else { return false };
        self.loudness(((v * 20.).round() + way as f32) / 20.);
        self.paint();
        true
    }
    pub fn dragging(&self, hit: Hit) -> bool {
        self.drag.is_some_and(|d| d.0 == hit)
    }
    /// The line being sung and the next one; nothing if lyrics are off.
    pub fn lines(&self) -> Option<(String, String)> {
        let m = self.media.as_ref().filter(|_| self.lyrics)?;
        let words = self.words.as_ref().filter(|w| w.song == (m.title.clone(), m.artist.clone()));
        let say = |s: &str| Some((s.to_string(), String::new()));
        match words {
            None => say("…"),
            Some(w) if w.lines.is_empty() => say(tr("No lyrics for this song", "Нет текста этой песни")),
            Some(w) => Some(w.at(self.position())),
        }
    }
    pub fn send(&self, key: MediaKey) {
        if let Some(k) = &self.keys {
            let _ = k.send(key);
        }
    }
    fn seek(&mut self, to: f64) {
        if self.can_seek() {
            let to = to.clamp(0., self.media.as_ref().map_or(0., |m| m.length));
            self.sought = Some((Instant::now(), to));
            self.send(MediaKey::Seek(to));
        }
    }
    /// How far along this line the finger is, 0 to 1.
    unsafe fn under_finger(&self, line: Hit) -> f64 {
        let mut at = zeroed();
        GetCursorPos(&mut at);
        let area = layout(self.lyrics).into_iter().find(|l| l.0 == line).unwrap().1;
        ((self.sheet.inside(at).0 - area.0) / area.2).clamp(0., 1.) as f64
    }
    /// One step of everything that moves; true while it fades. The bars are no reason to hurry.
    pub unsafe fn step(&mut self, dt: f32) -> bool {
        if !self.sheet.open && self.sheet.hidden() {
            return false;
        }
        let s = SHARED.lock().unwrap();
        let (media, wave) = (s.media.clone(), s.wave);
        let loud = s.machine.as_ref().and_then(|m| m.player);
        self.words = s.words.clone();
        drop(s);
        let mut fresh = wave != self.wave;
        if loud.is_some() && loud != self.loud && self.drag.is_none() && self.set.elapsed() > Duration::from_millis(600) {
            self.loud = loud;
            fresh = true;
        }
        self.wave = wave;
        if media != self.media {
            let song = |m: &Option<MediaInfo>| m.as_ref().map(|m| (m.title.clone(), m.artist.clone()));
            if song(&media) != song(&self.media) {
                (self.drag, self.sought) = (None, None);
            }
            if media.as_ref().map(|m| &m.app) != self.media.as_ref().map(|m| &m.app) {
                self.loud = None;
            }
            self.media = media;
            fresh = true;
        }
        if self.sought.is_some_and(|(t, _)| t.elapsed() > Duration::from_millis(1500)) {
            self.sought = None;
        }
        if let Some((line, old)) = self.drag {
            let to = self.under_finger(line);
            if to != old {
                (self.drag, fresh) = (Some((line, to)), true);
                if line == Hit::Loud {
                    self.loudness(to as f32);
                }
            }
        }
        let second = self.position() as u32;
        fresh |= second != self.second;
        self.second = second;
        let lines = self.lines().unwrap_or_default();
        fresh |= lines != self.shown;
        self.shown = lines;
        if fresh {
            self.paint();
        }
        let left = self.since.elapsed() > Duration::from_millis(400) && GetForegroundWindow() != self.window();
        if self.sheet.open && (left || self.media.is_none()) {
            self.sheet.open = false;
        }
        self.sheet.fade(dt)
    }
    /// True when the message was for the player and is dealt with.
    pub unsafe fn pressed(&mut self, msg: &MSG) -> bool {
        let (x, y) = self.sheet.inside(msg.pt);
        let hit = layout(self.lyrics).into_iter().find(|(_, a)| x >= a.0 && x < a.0 + a.2 && y >= a.1 && y < a.1 + a.3).map(|h| h.0);
        let hit = hit.filter(|h| match h {
            Hit::Seek => self.can_seek(),
            Hit::Loud => self.loud.is_some(),
            _ => true,
        });
        match msg.message {
            WM_MOUSEMOVE => {
                if self.drag.is_none() && hit != self.hover {
                    self.hover = hit;
                    self.paint();
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if matches!(hit, Some(Hit::Seek | Hit::Loud)) => {
                let line = hit.unwrap();
                let at = self.under_finger(line);
                self.drag = Some((line, at));
                if line == Hit::Loud {
                    self.loudness(at as f32);
                }
                SetCapture(msg.hwnd);
                self.paint();
            }
            WM_LBUTTONUP => {
                if let Some((line, _)) = self.drag {
                    ReleaseCapture();
                    let to = self.under_finger(line);
                    self.drag = None;
                    match line {
                        Hit::Loud => self.loudness(to as f32),
                        _ => self.seek(to * self.media.as_ref().map_or(0., |m| m.length)),
                    }
                    self.paint();
                } else {
                    match hit {
                        Some(Hit::Previous) => self.send(MediaKey::Previous),
                        Some(Hit::Toggle) => self.send(MediaKey::Toggle),
                        Some(Hit::Next) => self.send(MediaKey::Next),
                        _ => (),
                    }
                }
            }
            WM_KEYDOWN => match msg.wParam as u16 {
                VK_ESCAPE => self.sheet.open = false,
                VK_SPACE => self.send(MediaKey::Toggle),
                VK_LEFT => self.seek(self.position() - 5.),
                VK_RIGHT => self.seek(self.position() + 5.),
                VK_UP | VK_DOWN => {
                    self.louder(if msg.wParam as u16 == VK_UP { 1 } else { -1 });
                }
                _ => return false,
            },
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONUP => (),
            _ => return false,
        }
        true
    }
    pub unsafe fn restore(&mut self) {
        self.sheet.open = false;
        while self.sheet.fade(1.) {}
    }
    /// The player over a picture, without touching the desktop.
    pub fn preview(&mut self, f: &Frame, corner: POINT, s: f32) -> (POINT, i32, Vec<u32>) {
        (self.media, self.wave) = (Data::sample().media, SAMPLE);
        (self.lyrics, self.loud) = (true, Some(0.6));
        let song = self.media.as_ref().map(|m| (m.title.clone(), m.artist.clone())).unwrap();
        self.words = Some(Arc::new(Words { song, lines: lrc("[01:20.00] Light runs along the edge\n[01:26.00] And bends where the water was") }));
        self.sheet.open = true;
        self.fit(corner, s);
        self.sheet.over(f);
        self.paint();
        self.sheet.picture()
    }
}

// ---------- lyrics ----------
pub struct Words {
    song: (String, String),    // title, artist
    lines: Vec<(f64, String)>, // when each starts; empty: none were found
}
impl Words {
    fn at(&self, second: f64) -> (String, String) {
        let n = self.lines.partition_point(|l| l.0 <= second + 0.2);
        let line = |i: Option<usize>| i.and_then(|i| self.lines.get(i)).map(|l| l.1.clone()).unwrap_or_default();
        let now = line(n.checked_sub(1));
        (if now.is_empty() { "♪".into() } else { now }, line(Some(n)))
    }
}
/// Lines like "[01:02.30] words"; a line sung twice has two times.
fn lrc(text: &str) -> Vec<(f64, String)> {
    let mut out = vec![];
    for mut line in text.lines() {
        let mut times = vec![];
        while let Some((stamp, rest)) = line.trim_start().strip_prefix('[').and_then(|l| l.split_once(']')) {
            let time = stamp.split_once(':').and_then(|(m, s)| Some(m.parse::<f64>().ok()? * 60. + s.parse::<f64>().ok()?));
            times.extend(time);
            line = rest;
        }
        out.extend(times.into_iter().map(|t| (t, line.trim().to_string())));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}
/// The text of a JSON string field, unescaped.
fn string(json: &str, key: &str) -> Option<String> {
    let tag = format!("\"{key}\":\"");
    let mut rest = json[json.find(&tag)? + tag.len()..].chars();
    let mut out: Vec<u16> = vec![];
    loop {
        let c = match rest.next()? {
            '"' => return Some(String::from_utf16_lossy(&out)),
            '\\' => match rest.next()? {
                'n' => '\n',
                'r' | 'b' | 'f' => continue,
                't' => ' ',
                'u' => {
                    let hex: String = rest.by_ref().take(4).collect();
                    out.push(u16::from_str_radix(&hex, 16).ok()?);
                    continue;
                }
                c => c,
            },
            c => c,
        };
        out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
}
fn find(title: &str, artist: &str, length: f64) -> Vec<(f64, String)> {
    let ask = |more: &str| {
        let url = format!("https://lrclib.net/api/get?track_name={}&artist_name={}{more}", escaped(title), escaped(artist));
        get(&url).and_then(|j| string(&j, "syncedLyrics")).map(|t| lrc(&t)).filter(|l| !l.is_empty())
    };
    // The recording of the same length first: its times fit.
    let exact = if length > 0. { ask(&format!("&duration={length:.0}")) } else { None };
    exact.or_else(|| ask("")).unwrap_or_default()
}
/// Asks only while the player is open and the user has switched lyrics on.
pub fn watch_words() {
    let mut last = None;
    loop {
        thread::sleep(Duration::from_millis(300));
        let s = SHARED.lock().unwrap();
        let wanted = s.player && s.lyrics;
        let Some((song, length)) = s.media.as_ref().filter(|_| wanted).map(|m| ((m.title.clone(), m.artist.clone()), m.length)) else { continue };
        drop(s);
        if last.as_ref() == Some(&song) {
            continue;
        }
        // Without an artist there is nothing to look for, and private windows tell none.
        let lines = if song.1.trim().is_empty() { vec![] } else { find(&song.0, &song.1, length) };
        last = Some(song.clone());
        SHARED.lock().unwrap().words = Some(Arc::new(Words { song, lines }));
    }
}
#[test]
fn reads_lyrics() {
    let j = r#"{"plainLyrics":"say \"syncedLyrics\"","syncedLyrics":"[00:10.50] \u041f\u0440\u0438 \"x\"\n[00:05.00][00:20.00] again\n[ar:me]\n[00:30.00] "}"#;
    let w = Words { song: Default::default(), lines: lrc(&string(j, "syncedLyrics").unwrap()) };
    let at = |s: f64| w.at(s);
    assert_eq!(at(0.), ("♪".into(), "again".into()));
    assert_eq!(at(11.), ("При \"x\"".into(), "again".into()));
    assert_eq!(at(99.), ("♪".into(), "".into()), "an empty line is a pause");
    assert!(string(r#"{"syncedLyrics":null}"#, "syncedLyrics").is_none());
}
#[test]
#[ignore = "uses the network"]
fn lyrics_live() {
    assert!(find("Bohemian Rhapsody", "Queen", 355.).len() > 20);
    assert!(find("Zzzqq", "Nobodyxx", 100.).is_empty());
}
pub const SAMPLE: Wave = [0.55, 0.95, 0.4, 0.75, 0.3];

#[test]
fn hears_low_and_high() {
    let loudest = |hz: f32| {
        let tone = (0..4800).map(|i| (i as f32 / 48000. * hz * 2. * PI).sin());
        let b = Ear::default().bands(tone, 48000.);
        (0..BARS).max_by(|&i, &j| b[i].total_cmp(&b[j])).unwrap()
    };
    assert_eq!([50., 230., 700., 2200., 9000.].map(loudest), [0, 1, 2, 3, 4]);
}
#[test]
fn bars_rise_and_rest() {
    let mut e = Ear::default();
    let loud = (0..10).fold([0.; BARS], |_, _| e.show([0.01; BARS])); // quiet music
    assert!(loud.iter().all(|&v| v > 0.9 && v <= 1.), "{loud:?}");
    let rest = (0..60).fold(loud, |_, _| e.show([0.; BARS]));
    assert_eq!(rest, [0.; BARS]);
}
#[test]
fn seeks_within_the_song() {
    let (tx, rx) = channel();
    let mut p = Player::new(bar::pane());
    p.keys = Some(tx);
    p.media = Data::sample().media.map(|m| MediaInfo { playing: false, ..m });
    p.seek(500.);
    assert!(matches!(rx.try_recv(), Ok(MediaKey::Seek(v)) if v == 214.));
    assert_eq!(p.position(), 214., "shown before the player answers");
    p.media.as_mut().unwrap().seek = false;
    p.seek(10.);
    assert!(rx.try_recv().is_err(), "a radio cannot be wound back");
}
#[test]
#[ignore = "timing, run by hand"]
fn player_speed() {
    unsafe {
        let (mut t, input) = (0, GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() });
        GdiplusStartup(&mut t, &input, null_mut());
    }
    let mut p = Player::new(bar::pane());
    let f = Frame { px: vec![0xff806040; 1920 * 1080], w: 1920, h: 1080, x: 0, y: 0 };
    p.preview(&f, POINT { x: 10, y: 980 }, 1.25);
    let t = Instant::now();
    (0..50).for_each(|_| p.paint());
    println!("player {:.1} ms", t.elapsed().as_secs_f32() * 20.);
}
#[test]
#[ignore = "listens to this computer"]
fn hears_the_speakers() {
    SHARED.lock().unwrap().listen = true;
    thread::spawn(listen);
    for _ in 0..12 {
        thread::sleep(Duration::from_millis(250));
        println!("{:?}", SHARED.lock().unwrap().wave);
    }
}
