//! Things to do with reminders, a timer, and the Windows notifications both send.
use super::*;
use windows::{
    core::HSTRING,
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{ToastNotification, ToastNotificationManager},
};
const DAY: i64 = 86400;
const UNDO: Duration = Duration::from_secs(4); // a finished task stays this long
pub const FIRST: f32 = 52.; // middle of the first row, logical px
pub const ROW: f32 = 27.;
const ROWS: usize = 4;
const FIELD: f32 = WIDE - 42.; // room for what is typed
const EVERY_DAY: u8 = 127;
const WORKDAYS: u8 = 31;

/// Seconds on the wall clock, whole days from midnight.
pub fn seconds(t: &SYSTEMTIME) -> i64 {
    let mut f: FILETIME = unsafe { zeroed() };
    unsafe { windows_sys::Win32::System::Time::SystemTimeToFileTime(t, &mut f) };
    ((f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64) / 10_000_000
}

pub struct Task {
    pub text: String,
    pub due: Option<i64>,
    pub days: u8, // comes back on these days of the week, bit 0 = Monday
    told: bool,
    pub done: Option<Instant>,
    pub open: bool, // being changed, its text is in the draft
}
impl Task {
    fn new(text: &str, now: i64) -> Self {
        let (text, due, days) = parse(text, now);
        Self { text, due, days, told: false, done: None, open: false }
    }
    /// The next time of one that comes back.
    fn next(&self) -> Option<i64> {
        let due = self.due?;
        (1..=7).map(|d| due + d * DAY).find(|t| self.days >> weekday(*t) & 1 == 1)
    }
}
#[derive(Default)]
pub struct Tasks {
    pub list: Vec<Task>,
    pub draft: Option<String>, // being typed
    caret: usize,              // in the draft, in characters
    tail: String,              // the time as the draft of an open task ends with it
    top: usize,                // first row in view
}
fn path() -> PathBuf {
    settings_path().with_file_name("tasks.txt")
}
impl Tasks {
    pub fn sample(now: i64) -> Self {
        let mut t = Self::default();
        for text in ["Water the plants every day 10:10", "Call Alice 18:30", "Dentist tomorrow 11:00", "Buy oat milk"] {
            t.add(Task::new(text, now));
        }
        t.list[0].due = Some(now - 39 * 60); // late
        t
    }
    pub fn load() -> Self {
        let bytes = fs::read(path()).unwrap_or_default();
        Self { list: read(&String::from_utf8_lossy(&bytes)), ..Self::default() }
    }
    /// By way of a second file: a crash in the middle must not lose the list.
    pub fn save(&self) {
        let _ = fs::create_dir_all(path().parent().unwrap());
        let new = path().with_extension("new");
        if fs::write(&new, write(&self.list)).is_ok() {
            let _ = fs::rename(new, path());
        }
    }
    fn add(&mut self, new: Task) {
        let due = new.due;
        let at = self.list.iter().position(|t| due.is_some_and(|d| t.due.is_none_or(|o| o > d))).unwrap_or(self.list.len());
        self.list.insert(at, new);
        self.top = self.top.min(at).max((at + 1).saturating_sub(self.room()));
    }
    fn opened(&self) -> Option<usize> {
        self.list.iter().position(|t| t.open)
    }
    /// A new task is typed above the list.
    pub fn above(&self) -> bool {
        self.draft.is_some() && self.opened().is_none()
    }
    fn room(&self) -> usize {
        ROWS - self.above() as usize
    }
    /// The tasks in view with the middle of their rows.
    pub fn rows(&self) -> impl Iterator<Item = (usize, f32)> + '_ {
        let down = self.above() as usize;
        (self.top..self.list.len()).take(self.room()).enumerate().map(move |(row, i)| (i, FIRST + (row + down) as f32 * ROW))
    }
    /// Share of the list above the view and in it, if it does not fit.
    pub fn bar(&self) -> Option<(f32, f32)> {
        let all = self.list.len();
        (all > self.room()).then(|| (self.top as f32 / all as f32, self.room() as f32 / all as f32))
    }
    pub fn scroll(&mut self, way: i32) {
        let last = self.list.len().saturating_sub(self.room());
        self.top = self.top.saturating_add_signed(-way as isize).min(last);
    }
    /// The task under the mouse.
    pub fn at(&self, y: f32) -> Option<usize> {
        self.rows().find(|r| (r.1 - y).abs() < ROW / 2.).map(|r| r.0)
    }
    /// A click: a circle finishes the task or takes that back, a text is there to change, the rest is
    /// for a new one. True if there is something to save.
    pub fn press(&mut self, x: f32, y: f32, now: i64) -> bool {
        let plus = y < 40. && x > WIDE - 50.;
        match self.at(y) {
            Some(i) if x < 44. => {
                if self.list[i].open {
                    self.close();
                }
                let done = &mut self.list[i].done;
                *done = if done.is_some() { None } else { Some(Instant::now()) };
                true
            }
            Some(i) if self.list[i].open => self.point(x),
            Some(i) if self.list[i].done.is_some() => false,
            Some(i) => {
                let (text, due) = (self.list[i].text.clone(), self.list[i].due);
                let saved = self.leave(now);
                // Saving the last one may have moved it.
                if let Some(t) = self.list.iter_mut().find(|t| t.text == text && t.due == due) {
                    t.open = true;
                    self.tail = t.due.map_or(String::new(), |d| format!(" {}", said(d, t.days, now)));
                    let draft = text + &self.tail;
                    self.caret = draft.chars().count() - self.tail.chars().count();
                    self.draft = Some(draft);
                }
                saved
            }
            None if self.above() && !plus => (y - FIRST).abs() < ROW / 2. && self.point(x),
            None => {
                let (open, saved) = (self.opened().is_some(), self.leave(now));
                if plus || !open {
                    (self.draft, self.caret) = (Some(String::new()), 0);
                }
                saved
            }
        }
    }
    /// Puts the caret where the mouse is.
    fn point(&mut self, x: f32) -> bool {
        let (shown, _) = self.view();
        let first = self.draft.iter().flat_map(|d| d.chars()).count() - shown.chars().count();
        let near = |n: usize| (along(&shown, n) - (x - 21.)).abs();
        let n = (0..=shown.chars().count()).min_by(|a, b| near(*a).total_cmp(&near(*b)));
        self.caret = first + n.unwrap_or(0);
        false
    }
    /// The draft from where the caret is still in view, and the place of the caret.
    pub fn view(&self) -> (String, f32) {
        let mut text = self.draft.clone().unwrap_or_default();
        let mut n = self.caret;
        while along(&text, n) > FIELD - 4. {
            text.remove(0);
            n -= 1;
        }
        let x = along(&text, n);
        (text, x)
    }
    /// When the draft would remind.
    pub fn hint(&self, now: i64) -> Option<String> {
        let (_, due, days) = parse(self.draft.as_ref()?, now);
        due.map(|d| if days == 0 { when(d, now) } else { said(d, days, now) })
    }
    /// The keys that are no letters. True if it was one for the draft.
    pub fn key(&mut self, vk: u16) -> bool {
        let Some(text) = &mut self.draft else { return false };
        let all = text.chars().count();
        match vk {
            VK_LEFT => self.caret = self.caret.saturating_sub(1),
            VK_RIGHT => self.caret = (self.caret + 1).min(all),
            VK_HOME => self.caret = 0,
            VK_END => self.caret = all,
            VK_DELETE if self.caret < all => {
                text.remove(byte(text, self.caret));
            }
            VK_DELETE => (),
            _ => return false,
        }
        true
    }
    /// True if there is something to save.
    pub fn typed(&mut self, ch: u32, now: i64) -> bool {
        let open = self.opened();
        let Some(text) = &mut self.draft else { return false };
        match ch {
            8 if self.caret > 0 => {
                self.caret -= 1;
                text.remove(byte(text, self.caret));
            }
            // Ctrl+Backspace: the word before the caret
            127 => {
                let end = byte(text, self.caret);
                let from = text[..end].trim_end().rfind(' ').map_or(0, |i| i + 1);
                self.caret -= text[from..end].chars().count();
                text.replace_range(from..end, "");
            }
            13 => {
                let empty = text.trim().is_empty();
                if let Some(i) = open.filter(|_| empty) {
                    self.remove(i);
                    return true;
                }
                let saved = self.leave(now);
                if open.is_none() && !empty {
                    self.draft = Some(String::new()); // for the next one
                }
                return saved;
            }
            27 => self.close(),
            _ => {
                if let Some(c) = char::from_u32(ch).filter(|c| !c.is_control() && text.chars().count() < 200) {
                    text.insert(byte(text, self.caret), c);
                    self.caret += 1;
                }
            }
        }
        false
    }
    /// Every line of a pasted list becomes a task of its own.
    pub fn paste(&mut self, s: &str, now: i64) -> bool {
        let one = self.opened().is_some();
        let mut saved = false;
        for (i, line) in s.lines().map(str::trim).filter(|l| !l.is_empty()).enumerate() {
            if i > 0 {
                saved |= self.typed(if one { 32 } else { 13 }, now);
            }
            line.chars().for_each(|c| {
                self.typed(if c == '\t' { 32 } else { c as u32 }, now);
            });
        }
        saved
    }
    /// Forgets the draft.
    fn close(&mut self) {
        (self.draft, self.caret) = (None, 0);
        self.list.iter_mut().for_each(|t| t.open = false);
    }
    /// The user went elsewhere: what is typed so far is kept.
    pub fn leave(&mut self, now: i64) -> bool {
        let text = self.draft.take().unwrap_or_default();
        let old = self.opened();
        self.close();
        if text.trim().is_empty() {
            return false;
        }
        let mut new = Task::new(&text, now);
        if let Some(i) = old {
            let was = self.list.remove(i);
            // The time was left alone: it stays as it was, a late one too.
            if let Some(t) = text.strip_suffix(&self.tail).map(str::trim).filter(|_| was.due.is_some()) {
                if t == was.text || parse(t, now).1.is_none() {
                    new = Task { text: if t.is_empty() { was.text } else { t.into() }, ..was };
                }
            }
        }
        self.add(new);
        true
    }
    pub fn remove(&mut self, i: usize) {
        if self.list[i].open {
            self.close();
        }
        self.list.remove(i);
        self.scroll(0);
    }
    pub fn postpone(&mut self, i: usize, to: i64) {
        if self.list[i].open {
            self.close();
        }
        let t = self.list.remove(i);
        self.add(Task { due: Some(to), told: false, done: None, ..t });
    }
    /// Drops what is finished. The tasks whose time has come, and whether there is something to save.
    pub fn tick(&mut self, now: i64) -> (Vec<String>, bool) {
        let mut changed = false;
        while let Some(i) = self.list.iter().position(|t| t.done.is_some_and(|d| d.elapsed() >= UNDO)) {
            let (t, top) = (self.list.remove(i), self.top);
            if let Some(due) = t.next() {
                self.add(Task { due: Some(due), told: false, done: None, ..t });
                self.top = top;
            }
            changed = true;
        }
        // One that comes back does so even if the last time was missed.
        for t in self.list.iter_mut().filter(|t| t.done.is_none() && !t.open) {
            while let Some(d) = t.next().filter(|d| *d <= now) {
                (t.due, t.told, changed) = (Some(d), false, true);
            }
        }
        self.scroll(0);
        let mut due = vec![];
        for t in self.list.iter_mut().filter(|t| !t.told && t.done.is_none() && t.due.is_some_and(|d| d <= now)) {
            t.told = true;
            due.push(t.text.clone());
        }
        changed |= !due.is_empty();
        (due, changed)
    }
}
fn write(list: &[Task]) -> String {
    let open = list.iter().filter(|t| t.done.is_none() || t.days != 0);
    // The days share a number with "told", so older lists can still be read.
    open.map(|t| format!("{}\t{}\t{}\n", t.due.unwrap_or(0), t.days as u32 * 2 + t.told as u32, t.text)).collect()
}
fn read(s: &str) -> Vec<Task> {
    let task = |l: &str| {
        let mut f = l.splitn(3, '\t');
        let due = f.next()?.parse().ok()?;
        let n: u32 = f.next()?.parse().unwrap_or(0);
        Some(Task { text: f.next()?.into(), due: Some(due).filter(|d| *d > 0), days: (n / 2) as u8 & EVERY_DAY, told: n & 1 == 1, done: None, open: false })
    };
    s.lines().filter_map(task).collect()
}

/// Where the character starts.
fn byte(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |c| c.0)
}
/// Width of the first characters; the bar makes spaces at the end count.
fn along(s: &str, n: usize) -> f32 {
    let wide = |s: &str| paint::measure(s, 13., paint::REGULAR);
    wide(&format!("{}|", &s[..byte(s, n)])) - wide("|")
}
/// 0 = Monday, as day 0 was.
fn weekday(t: i64) -> i64 {
    t.div_euclid(DAY) % 7
}
const DAYS: [(&str, &str); 7] = [
    ("monday", "понедельник"), ("tuesday", "вторник"), ("wednesday", "среду"),
    ("thursday", "четверг"), ("friday", "пятницу"), ("saturday", "субботу"),
    ("sunday", "воскресенье"),
];
const SHORT: [(&str, &str); 7] = [("Mon", "пн"), ("Tue", "вт"), ("Wed", "ср"), ("Thu", "чт"), ("Fri", "пт"), ("Sat", "сб"), ("Sun", "вс")];
const MONTHS: [(&str, &str); 12] = [
    ("january", "января"), ("february", "февраля"), ("march", "марта"), ("april", "апреля"), ("may", "мая"), ("june", "июня"),
    ("july", "июля"), ("august", "августа"), ("september", "сентября"), ("october", "октября"), ("november", "ноября"), ("december", "декабря"),
];
fn calendar(t: i64) -> SYSTEMTIME {
    let t = t * 10_000_000;
    let mut out = unsafe { zeroed() };
    unsafe { windows_sys::Win32::System::Time::FileTimeToSystemTime(&FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 }, &mut out) };
    out
}
/// Midnight of the next such day; None if there is none.
fn date(day: u16, month: u16, now: i64) -> Option<i64> {
    let year = calendar(now).wYear;
    let on = |y| seconds(&SYSTEMTIME { wYear: y, wMonth: month, wDay: day, ..unsafe { zeroed() } });
    [year, year + 1].map(on).into_iter().find(|t| *t >= now - now % DAY)
}
/// 25.12
fn dotted(w: &str) -> Option<(u16, u16)> {
    let (d, m) = w.trim_end_matches([',', '.']).split_once('.')?;
    (m.len() == 2).then_some((d.parse().ok()?, m.parse().ok()?))
}
/// Seconds after midnight for 9:05 or 18:30.
fn time(w: &str) -> Option<i64> {
    let (h, m) = w.trim_end_matches([',', '.']).split_once(':')?;
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !digits(h) || !digits(m) || h.len() > 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 3600 + m * 60)
}
fn unit(w: &str) -> Option<i64> {
    match w.trim_end_matches([',', '.']) {
        "m" | "min" | "mins" | "minute" | "minutes" | "м" | "мин" | "минуту" | "минуты" | "минут" => Some(60),
        "h" | "hour" | "hours" | "ч" | "час" | "часа" | "часов" => Some(3600),
        _ => None,
    }
}
/// Takes the time out of what was typed, in both languages: "18:30", "tomorrow 9:00", "in 10 min", "friday",
/// "25.12", "every monday 9:00". The text, the time and the days of the week it comes back on.
fn parse(text: &str, now: i64) -> (String, Option<i64>, u8) {
    let words: Vec<&str> = text.split_whitespace().collect();
    let low: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let word = |i: usize| low.get(i).map_or("", |w| w.trim_end_matches([',', '.']));
    let mut used = vec![false; words.len()];
    let today = now - now % DAY;
    let (mut at, mut after, mut on, mut days) = (None, None, None, 0u8);
    for i in 0..words.len() {
        if used[i] {
            continue;
        }
        let before = if i > 0 { word(i - 1) } else { "" };
        let name = DAYS.iter().position(|d| word(i) == d.0 || word(i) == d.1);
        match word(i) {
            "today" | "сегодня" if on.is_none() => (on, used[i]) = (Some(today), true),
            "tomorrow" | "завтра" if on.is_none() => (on, used[i]) = (Some(today + DAY), true),
            "послезавтра" if on.is_none() => (on, used[i]) = (Some(today + 2 * DAY), true),
            "daily" | "ежедневно" if days == 0 => (days, used[i]) = (EVERY_DAY, true),
            "every" | "каждый" | "каждую" | "каждое" if days == 0 => {
                days = match word(i + 1) {
                    "day" | "день" => EVERY_DAY,
                    "weekday" | "workday" | "будний" | "рабочий" => WORKDAYS,
                    w => DAYS.iter().position(|d| w == d.0 || w == d.1).map_or(0, |d| 1 << d),
                };
                if days != 0 {
                    let two = matches!(word(i + 1), "будний" | "рабочий") && word(i + 2) == "день";
                    used[i..=i + 1 + two as usize].fill(true);
                }
            }
            "in" | "через" if after.is_none() => {
                let next = word(i + 1);
                let (n, rest) = next.split_at(next.bytes().take_while(|b| b.is_ascii_digit()).count());
                // "in 10 min", "in 10m", "in hour"
                let (name, last) = if rest.is_empty() && !n.is_empty() { (word(i + 2), i + 2) } else { (rest, i + 1) };
                let n = if n.is_empty() { Ok(1) } else { n.parse::<i64>() };
                if let (Ok(n @ 1..=9999), Some(u)) = (n, unit(name)) {
                    after = Some(n * u);
                    used[i..=last].fill(true);
                }
            }
            w if at.is_none() && time(w).is_some() => {
                (at, used[i]) = (time(w), true);
                if matches!(before, "at" | "в" | "к") {
                    used[i - 1] = true;
                }
            }
            _ if on.is_none() && name.is_some() => {
                on = Some(today + (name.unwrap() as i64 - weekday(now)).rem_euclid(7) * DAY);
                used[i] = true;
                if matches!(before, "on" | "в" | "во") {
                    used[i - 1] = true;
                }
            }
            w if on.is_none() => {
                let month = MONTHS.iter().position(|m| word(i + 1) == m.0 || word(i + 1) == m.1);
                let named = month.and_then(|m| Some((w.parse().ok()?, m as u16 + 1)));
                if let Some(day) = named.or(dotted(w)).and_then(|(d, m)| date(d, m, now)) {
                    on = Some(day);
                    used[i..=i + named.is_some() as usize].fill(true);
                    if before == "on" {
                        used[i - 1] = true;
                    }
                }
            }
            _ => (),
        }
    }
    let time = at.unwrap_or(9 * 3600);
    let due = match (after, on) {
        (Some(s), _) => now + s,
        _ if days != 0 => {
            let first = (0..=7).map(|d| today + d * DAY + time);
            first.into_iter().find(|t| *t > now && days >> weekday(*t) & 1 == 1).unwrap_or(now)
        }
        // A day of the week that is today, but too late: the next one.
        (_, Some(d)) if d == today && d + time <= now && low.iter().any(|w| DAYS.iter().any(|d| w == d.0 || w == d.1)) => d + 7 * DAY + time,
        (_, Some(d)) if d == today && at.is_none() && d + time <= now => now + 3600,
        (_, Some(d)) => d + time,
        _ => match at {
            Some(t) if today + t <= now => today + DAY + t,
            Some(t) => today + t,
            None => return (words.join(" "), None, 0),
        },
    };
    let left: Vec<&str> = words.iter().zip(&used).filter(|w| !w.1).map(|w| *w.0).collect();
    (if left.is_empty() { tr("Reminder", "Напоминание").into() } else { left.join(" ") }, Some(due), days)
}
fn clock(t: i64) -> String {
    let t = t.rem_euclid(DAY);
    format!("{}:{:02}", t / 3600, t / 60 % 60)
}
/// The time in words that are understood again.
fn said(due: i64, days: u8, now: i64) -> String {
    let (t, c) = (clock(due), calendar(due));
    match (days, due.div_euclid(DAY) - now.div_euclid(DAY)) {
        (0, 1) => format!("{} {t}", tr("tomorrow", "завтра")),
        (0, 2..) => format!("{}.{:02} {t}", c.wDay, c.wMonth),
        (0, _) => t,
        (EVERY_DAY, _) => format!("{} {t}", tr("every day", "каждый день")),
        (WORKDAYS, _) => format!("{} {t}", tr("every weekday", "каждый будний день")),
        _ => {
            let d = weekday(due) as usize;
            let every = ["каждый", "каждую", "каждое"][match d { 2 | 4 | 5 => 1, 6 => 2, _ => 0 }];
            format!("{} {} {t}", tr("every", every), tr(DAYS[d].0, DAYS[d].1))
        }
    }
}
/// The time of a task as its row shows it.
pub fn when(due: i64, now: i64) -> String {
    let (t, c) = (clock(due), calendar(due));
    match due.div_euclid(DAY) - now.div_euclid(DAY) {
        0 => t,
        1 => format!("{} {t}", tr("tomorrow", "завтра")),
        -1 => format!("{} {t}", tr("yesterday", "вчера")),
        2..=6 => {
            let d = SHORT[weekday(due) as usize];
            format!("{} {t}", tr(d.0, d.1))
        }
        d if d > 0 => format!("{}.{:02} {t}", c.wDay, c.wMonth),
        d => format!("{} {}", -d, tr("days ago", "дн. назад")),
    }
}

pub struct Timer {
    minutes: u64,
    whole: Duration,
    left: Option<Duration>, // at the last start or pause; None: not started
    end: Option<Instant>,   // running
    shown: u64,
}
impl Default for Timer {
    fn default() -> Self {
        Self { minutes: 5, whole: Duration::ZERO, left: None, end: None, shown: 0 }
    }
}
impl Timer {
    pub fn sample() -> Self {
        Self { whole: Duration::from_secs(1500), left: Some(Duration::from_secs(1112)), end: Some(Instant::now() + Duration::from_secs(1112)), ..Self::default() }
    }
    pub fn running(&self) -> bool {
        self.end.is_some()
    }
    pub fn started(&self) -> bool {
        self.left.is_some()
    }
    fn rest(&self, now: Instant) -> Duration {
        let paused = self.left.unwrap_or(Duration::from_secs(self.minutes * 60));
        self.end.map_or(paused, |e| e.saturating_duration_since(now))
    }
    /// Seconds to go and the share of the whole.
    pub fn look(&self) -> (u64, f32) {
        let rest = self.rest(Instant::now()).as_secs_f32();
        (rest.ceil() as u64, if self.started() { rest / self.whole.as_secs_f32().max(1.) } else { 1. })
    }
    pub fn step(&mut self, up: bool) {
        if !self.started() {
            let by = if self.minutes < 10 || self.minutes == 10 && !up { 1 } else { 5 };
            self.minutes = if up { self.minutes + by } else { self.minutes - by.min(self.minutes) }.clamp(1, 180);
        }
    }
    /// Left: less, or stop. Middle: start or pause. Right: more, or a minute on top.
    pub fn press(&mut self, button: usize, now: Instant) {
        let rest = self.rest(now);
        match button {
            0 if self.started() => (self.left, self.end) = (None, None),
            1 if self.running() => (self.left, self.end) = (Some(rest), None),
            1 => {
                if !self.started() {
                    self.whole = rest;
                }
                (self.left, self.end) = (Some(rest), Some(now + rest));
            }
            2 if self.started() => {
                let more = Duration::from_secs(60);
                self.whole = self.whole.max(rest + more);
                self.left = Some(rest + more);
                self.end = self.end.map(|e| e + more);
            }
            _ => self.step(button == 2),
        }
    }
    /// Whether the picture is old, and the minutes that have just run out.
    pub fn beat(&mut self, now: Instant) -> (bool, Option<u64>) {
        let Some(end) = self.end else { return (false, None) };
        if now >= end {
            (self.left, self.end) = (None, None);
            return (true, Some((self.whole.as_secs() + 30) / 60));
        }
        let s = self.look().0;
        (std::mem::replace(&mut self.shown, s) != s, None)
    }
}

const ID: &str = "LiquidWidgets";
pub fn xml(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).map(|c| match c {
        '&' => "&amp;".into(),
        '<' => "&lt;".into(),
        '>' => "&gt;".into(),
        c => c.to_string(),
    }).collect()
}
/// A Windows notification that stays until it is closed. Windows itself does the snoozing.
fn show(title: &str, body: &str, snooze: bool) -> windows::core::Result<()> {
    let (key, name) = (wide(&format!("Software\\Classes\\AppUserModelId\\{ID}")), wide("Liquid Widgets"));
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), w!("DisplayName"), REG_SZ, name.as_ptr().cast(), name.len() as u32 * 2) };
    let button = |what: &str| format!("<action activationType='system' arguments='{what}' content=''/>");
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(format!(
        "<toast scenario='reminder'><visual><binding template='ToastGeneric'><text>{}</text><text>{}</text></binding></visual>\
         <actions>{}{}</actions><audio src='ms-winsoundevent:Notification.{}'/></toast>",
        xml(title), xml(body), if snooze { button("snooze") } else { String::new() }, button("dismiss"),
        if snooze { "Reminder" } else { "Looping.Alarm' loop='false" },
    )))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(ID))?.Show(&ToastNotification::CreateToastNotification(&doc)?)
}
/// In a thread of its own: Windows may take its time.
pub fn notify(title: String, body: String, snooze: bool) {
    thread::spawn(move || show(&title, &body, snooze));
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: i64 = 1000 * DAY + 12 * 3600; // noon
    #[test]
    fn takes_the_time_out() {
        let is = |s: &str, text: &str, after: Option<i64>| assert_eq!(parse(s, NOW), (text.into(), after.map(|a| NOW + a), 0), "{s}");
        is("Buy  milk", "Buy milk", None);
        is("Call Mom at 18:30", "Call Mom", Some(6 * 3600 + 1800));
        is("9:00 run", "run", Some(21 * 3600)); // gone today
        is("Позвонить маме завтра в 18:30", "Позвонить маме", Some(DAY + 6 * 3600 + 1800));
        is("dentist tomorrow", "dentist", Some(21 * 3600));
        is("tea in 10 min", "tea", Some(600));
        is("tea in 10m", "tea", Some(600));
        is("чай через 2 часа", "чай", Some(7200));
        is("чай через час", "чай", Some(3600));
        is("look in my room", "look in my room", None);
        is("score 25:99 in 5", "score 25:99 in 5", None);
        assert!(!parse("in 5 min", NOW).0.is_empty());
        assert_eq!(when(NOW + 1800, NOW), "12:30");
        // Day 1000 is a Sunday, 28 September 1603.
        is("dentist friday 10:00", "dentist", Some(5 * DAY - 2 * 3600));
        is("врач в среду", "врач", Some(3 * DAY - 3 * 3600));
        is("shop on sunday 18:00", "shop", Some(6 * 3600));
        is("shop sunday 10:00", "shop", Some(7 * DAY - 2 * 3600));
        is("gift 1.10 9:00", "gift", Some(3 * DAY - 3 * 3600));
        is("подарок 1 октября", "подарок", Some(3 * DAY - 3 * 3600));
        is("pay 10.50 for 31.02", "pay 10.50 for 31.02", None);
        for (s, days, after) in [
            ("pills every day 9:00", EVERY_DAY, 21), ("pills каждый день 13:00", EVERY_DAY, 1),
            ("pills every monday 9:00", 1, 21), ("pills каждую среду 9:00", 4, 69), ("pills каждый будний день 9:00", WORKDAYS, 21),
        ] {
            assert_eq!(parse(s, NOW), ("pills".into(), Some(NOW + after * 3600), days), "{s}");
        }
        // What an open task shows must mean the same when it is read again.
        for d in 0..9 {
            for days in [0, EVERY_DAY, WORKDAYS, 1 << weekday(NOW + d * DAY)] {
                let due = NOW + 3600 + d * DAY;
                if days == 0 || d == 0 && days != WORKDAYS {
                    assert_eq!(parse(&said(due, days, NOW), NOW).1, Some(due), "{}", said(due, days, NOW));
                }
                assert_eq!(parse(&said(due, days, NOW), NOW).2, days);
            }
        }
    }
    fn typing(t: &mut Tasks, s: &str) {
        s.chars().for_each(|c| {
            t.typed(c as u32, NOW);
        });
    }
    #[test]
    fn changes_and_repeats() {
        let mut t = Tasks::default();
        t.add(Task::new("milk 18:00", NOW));
        t.add(Task::new("pills every day 13:00", NOW));
        t.list[1].due = Some(NOW - 60); // late
        t.press(100., FIRST + ROW, NOW);
        assert_eq!(t.draft.as_deref(), Some("milk 11:59"));
        typing(&mut t, "!\r");
        assert!(t.list[0].text == "milk!" && t.list[0].due == Some(NOW - 60) && t.draft.is_none(), "the time stays");
        t.press(100., FIRST, NOW);
        t.key(VK_END);
        typing(&mut t, "\u{7f}19:00\r");
        assert_eq!((t.list[1].text.as_str(), t.list[1].due), ("milk!", Some(NOW + 7 * 3600)));
        t.press(100., FIRST + ROW, NOW);
        t.key(VK_HOME);
        t.key(VK_DELETE);
        t.press(100., FIRST, NOW); // to the other one: the first is kept
        assert!(t.list[1].text == "ilk!" && t.list[0].open);
        typing(&mut t, "\u{1b}");
        assert!(t.draft.is_none() && t.list[0].text == "pills");
        let due = t.list[0].due.unwrap();
        t.list[0].done = Instant::now().checked_sub(UNDO);
        t.tick(NOW);
        let again = &read(&write(&t.list))[1];
        assert_eq!((again.text.as_str(), again.due, again.days), ("pills", Some(due + DAY), EVERY_DAY));
        assert_eq!(t.tick(due + 3 * DAY + 5).0.len(), 2, "both are due");
        assert_eq!(t.list.iter().find(|t| t.days != 0).unwrap().due, Some(due + 3 * DAY));
        t.press(WIDE - 20., 20., NOW);
        t.paste("eggs\r\n\r\n  bread\n", NOW);
        assert!(t.leave(NOW) && t.list.len() == 4);
        t.remove(3);
        t.postpone(2, NOW);
        assert_eq!((t.list[0].text.as_str(), t.list.len()), ("eggs", 3));
    }
    #[test]
    fn keeps_and_reminds() {
        let mut t = Tasks { draft: Some(String::new()), ..Default::default() };
        for c in "b\ttea in 1 min\r".chars() {
            t.typed(c as u32, NOW);
        }
        for s in ["a", "c", "d", "e 12:00:0", "soon in 5 min"] {
            t.add(Task::new(s, NOW));
        }
        assert_eq!((t.list[0].text.as_str(), t.list[1].text.as_str(), t.list[2].text.as_str()), ("btea", "soon", "a"));
        assert!(!t.leave(NOW) && t.tick(NOW + 59).0.is_empty());
        assert_eq!(t.tick(NOW + 60), (vec!["btea".to_string()], true));
        assert_eq!(t.tick(NOW + 61), (vec![], false), "only once");
        let mut again = Tasks { list: read(&write(&t.list)), ..Default::default() };
        assert!(again.list.len() == 6 && again.tick(NOW + 62).0.is_empty(), "and not after a restart");
        assert!(again.press(20., FIRST, NOW) && again.list[0].done.is_some() && !again.press(100., FIRST, NOW));
        assert_eq!(read(&write(&again.list)).len(), 5, "finished ones are not kept");
        again.scroll(-9);
        assert_eq!(again.rows().map(|r| r.0).collect::<Vec<_>>(), [2, 3, 4, 5]);
    }
    #[test]
    fn counts_down() {
        let (mut t, now) = (Timer::default(), Instant::now());
        let s = Duration::from_secs;
        t.press(2, now); // 6 minutes
        t.press(1, now);
        t.press(1, now + s(60));
        assert!(t.started() && !t.running() && t.rest(now + s(999)) == s(300), "stands while paused");
        t.press(1, now + s(1000));
        t.press(2, now + s(1000));
        assert_eq!(t.beat(now + s(1359)).1, None);
        assert_eq!(t.beat(now + s(1360)), (true, Some(6)));
        assert!(!t.started());
        (0..99).for_each(|_| t.step(false));
        assert_eq!(t.minutes, 1);
    }
    /// Shows a real notification for a moment.
    #[test]
    #[ignore = "seen and heard"]
    fn notifies() {
        show("Tea & <cake>", "12:30", true).unwrap();
        thread::sleep(Duration::from_secs(3));
        let all = ToastNotificationManager::History().unwrap();
        let n = all.GetHistoryWithId(&HSTRING::from(ID)).unwrap().Size().unwrap();
        let on = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(ID)).unwrap().Setting();
        all.ClearWithId(&HSTRING::from(ID)).unwrap();
        println!("shown {n}, setting {on:?}");
        assert!(n > 0);
    }
}
