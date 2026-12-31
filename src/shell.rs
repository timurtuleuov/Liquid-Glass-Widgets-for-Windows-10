//! What the dock shows: pinned and running programs with crisp icons, network, volume.
use super::*;
use std::collections::HashMap;
use windows::{
    core::{Interface, BSTR, GUID, HSTRING, PCWSTR, PWSTR},
    Networking::Connectivity::NetworkInformation,
    Win32::{
        Foundation::{HWND as Handle, PROPERTYKEY as Key, SIZE as Size},
        System::Com::{StructuredStorage::PropVariantToStringAlloc, *},
        System::Variant::VARIANT,
        UI::Shell::{
            BHID_EnumItems, IEnumShellItems, IShellItem, IShellItem2, IShellItemImageFactory, IShellLinkW, SHCreateItemFromParsingName, ShellLink,
            PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
            SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY,
        },
    },
};

/// Baked icon side in pixels: about twice the size on screen, so that it can grow smoothly.
pub const TILE: i32 = 128;
const APP_ID: Key = Key { fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
const DESCRIPTION: Key = Key { fmtid: windows::core::GUID::from_u128(0x0cef7d53_fa64_11d1_a203_0000f81fedee), pid: 3 };

#[derive(Clone, PartialEq, Eq, Default)]
pub struct Program {
    pub name: String,
    pub open: String, // what starts another copy
    pub tile: Arc<Vec<u32>>,
    pub windows: Vec<isize>,
    pub id: String,
    pub exe: String,
}
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Net {
    #[default]
    Off,
    Wire,
    Wifi(u8),
}

unsafe fn property(store: &IPropertyStore, key: &Key) -> Option<String> {
    let v = store.GetValue(key).ok()?;
    let p = PropVariantToStringAlloc(&v).ok()?;
    taken(p).filter(|s| !s.is_empty())
}
unsafe fn taken(p: PWSTR) -> Option<String> {
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}
unsafe fn item(path: &str) -> Option<IShellItem2> {
    SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()
}
/// When the program of this window was started.
unsafe fn born(h: HWND) -> u64 {
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if p.is_null() {
        return u64::MAX;
    }
    let mut t: [FILETIME; 4] = zeroed();
    let [born, exit, kernel, user] = &mut t;
    GetProcessTimes(p, born, exit, kernel, user);
    CloseHandle(p);
    (t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64
}
unsafe fn exe_of(h: HWND) -> String {
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    exe(pid)
}
pub unsafe fn exe(pid: u32) -> String {
    let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if p.is_null() {
        return String::new();
    }
    let (mut b, mut n) = ([0u16; 1024], 1024);
    let ok = QueryFullProcessImageNameW(p, 0, b.as_mut_ptr(), &mut n);
    CloseHandle(p);
    if ok == 0 { String::new() } else { String::from_utf16_lossy(&b[..n as usize]) }
}
pub fn title(h: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, b.as_mut_ptr(), 256) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}
/// A window that Windows itself would give a taskbar button.
pub unsafe fn is_app(h: HWND) -> bool {
    let style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    if IsWindowVisible(h) == 0 || h == GetShellWindow() {
        return false;
    }
    let shy = style & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 || !GetWindow(h, GW_OWNER).is_null();
    if shy && style & WS_EX_APPWINDOW == 0 {
        return false;
    }
    let mut hidden = 0u32;
    DwmGetWindowAttribute(h, DWMWA_CLOAKED as _, (&mut hidden as *mut u32).cast(), 4);
    hidden == 0 && GetWindowTextLengthW(h) > 0
}
unsafe extern "system" fn collect(h: HWND, out: LPARAM) -> i32 {
    if is_app(h) {
        (*(out as *mut Vec<HWND>)).push(h);
    }
    1
}
pub fn windows_on_top_first() -> Vec<HWND> {
    let mut v: Vec<HWND> = vec![];
    unsafe { EnumWindows(Some(collect), (&mut v as *mut Vec<HWND>) as LPARAM) };
    v
}

// ---------- icons ----------
/// Square picture cut to its visible part; premultiplied.
fn trim(px: &[u32], w: i32, h: i32) -> Option<(Vec<u32>, i32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, -1, -1);
    for (i, p) in px.iter().enumerate() {
        if p >> 24 > 24 {
            let (x, y) = (i as i32 % w, i as i32 / w);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    if x1 < x0 {
        return None;
    }
    let side = (x1 - x0).max(y1 - y0) + 1;
    let (ox, oy) = (x0 - (side - (x1 - x0 + 1)) / 2, y0 - (side - (y1 - y0 + 1)) / 2);
    let at = |x: i32, y: i32| if x < 0 || y < 0 || x >= w || y >= h { 0 } else { px[(y * w + x) as usize] };
    Some(((0..side * side).map(|i| at(ox + i % side, oy + i / side)).collect(), side))
}
/// Average of a small area of the picture around (x, y), both in 0..1.
fn sample(px: &[u32], side: i32, x: f32, y: f32, step: f32) -> u32 {
    let mut sum = [0f32; 4];
    for i in 0..16 {
        let u = (x + ((i % 4) as f32 - 1.5) / 4. * step) * side as f32 - 0.5;
        let v = (y + ((i / 4) as f32 - 1.5) / 4. * step) * side as f32 - 0.5;
        let (fx, fy) = (u - u.floor(), v - v.floor());
        for (dx, dy, k) in [(0, 0, (1. - fx) * (1. - fy)), (1, 0, fx * (1. - fy)), (0, 1, (1. - fx) * fy), (1, 1, fx * fy)] {
            let (a, b) = (u.floor() as i32 + dx, v.floor() as i32 + dy);
            if a >= 0 && b >= 0 && a < side && b < side {
                let p = px[(b * side + a) as usize];
                (0..4).for_each(|c| sum[c] += ((p >> (c * 8)) & 255) as f32 * k / 16.);
            }
        }
    }
    (0..4).fold(0, |p, c| p | ((sum[c] + 0.5) as u32).min(255) << (c * 8))
}
/// Square icons fill a rounded tile. Loose logos stand on the glass as they are, over a soft
/// shadow of their own shape; dark ones get a light glow instead, to show up on dark glass.
fn bake(px: &[u32], side: i32) -> Vec<u32> {
    let solid = px.iter().filter(|&&p| p >> 24 > 200).count() as f32 / px.len() as f32;
    let full = solid > 0.93; // a circle covers 0.79, a rounded square 0.95
    let size = if full { 1. } else { 0.88 };
    let k = |v: i32| ((v as f32 + 0.5) / TILE as f32 - 0.5) / size + 0.5;
    let art = |i: i32| sample(px, side, k(i % TILE), k(i / TILE), 1. / TILE as f32 / size);
    if !full {
        let logo: Vec<u32> = (0..TILE * TILE).map(art).collect();
        let (mut light, mut weight) = (0, 1);
        for p in px {
            light += (p & 255).max((p >> 8) & 255).max((p >> 16) & 255) as u64;
            weight += (p >> 24) as u64;
        }
        let dark = light * 100 / weight < 30;
        let mut soft: Vec<u32> = logo.iter().map(|p| p >> 24).collect();
        for _ in 0..2 {
            crate::glass::blur(&mut soft, TILE as usize, TILE as usize, 3);
        }
        let (down, ink, strength) = if dark { (0, 0x00ffffff, 200) } else { (2 * TILE as usize, 0, 90) };
        return (0..logo.len())
            .map(|i| {
                let a = if i < down { 0 } else { (soft[i - down] & 255) * strength / 255 };
                lens::over(logo[i], lens::scale(0xff000000 | ink, a))
            })
            .collect();
    }
    let half = TILE as f32 / 2.;
    // Colour near the middle of the left side: fills the corners of square icons that round them.
    let edge = sample(px, side, 0.06, 0.5, 0.02) | 0xff000000;
    (0..TILE * TILE)
        .map(|i| {
            let (x, y) = ((i % TILE) as f32 + 0.5, (i / TILE) as f32 + 0.5);
            let (d, ..) = lens::field(x - half, y - half, half - 1., half - 1., half * 0.56);
            let cover = (d + 0.5).clamp(0., 1.);
            if cover == 0. {
                return 0;
            }
            // A thin lit rim, brightest at the top, ties the icon to the glass around it.
            let rim = (1. - (d - 1.6).abs() / 1.8).clamp(0., 1.) * (0.42 - 0.3 * y / TILE as f32);
            let a = (rim * 255.) as u32;
            let p = lens::over(a << 24 | a << 16 | a << 8 | a, lens::over(art(i), edge));
            lens::scale(p, (cover * 255.) as u32)
        })
        .collect()
}
/// Store icons come on a plate of the Windows accent colour. Takes a plain plate off again.
fn lift(px: &mut [u32], accent: u32) {
    let near = |p: u32| (0..3).all(|c| ((p >> (c * 8)) & 255).abs_diff((accent >> (c * 8)) & 255) < 6);
    let side = px.len().isqrt();
    if side < 8 || ![2 * side + 2, 3 * side - 3, px.len() - 2 * side - 3].iter().all(|&i| px[i] >> 24 == 255 && near(px[i])) {
        return;
    }
    let plate = px[2 * side + 2];
    for p in px {
        // The least opacity that explains the colour as something over the plate.
        let part = |c: u32| (((*p >> c) & 255) as f32, ((plate >> c) & 255) as f32);
        let a = [0, 8, 16].map(part).iter().map(|&(v, b)| if v > b { (v - b) / (255. - b) } else { (b - v) / b.max(1.) }).fold(0f32, f32::max);
        *p = [0, 8, 16].iter().fold(((a * 255.) as u32) << 24, |out, &c| {
            let (v, b) = part(c);
            out | ((v - (1. - a) * b).clamp(0., a * 255.) as u32) << c
        });
    }
}
unsafe fn accent() -> u32 {
    let (mut v, mut n) = (0u32, 4);
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent");
    RegGetValueW(HKEY_CURRENT_USER, key, w!("AccentColorMenu"), RRF_RT_REG_DWORD, null_mut(), (&mut v as *mut u32).cast(), &mut n);
    v.swap_bytes() >> 8 // stored as ABGR
}
unsafe fn picture(item: &IShellItem2) -> Option<(Vec<u32>, i32)> {
    let filled = |p: &(Vec<u32>, i32)| p.0.iter().filter(|&&p| p >> 24 > 128).count() as f32 / p.0.len() as f32;
    let large = picture_of(item, 256);
    // The shell puts a small icon into a large empty frame: then the small one is better.
    if let Some(l) = large.as_ref().filter(|l| filled(l) < 0.3) {
        if let Some(small) = picture_of(item, 48).filter(|s| filled(s) > filled(l) * 1.6) {
            return Some(small);
        }
    }
    large
}
unsafe fn picture_of(item: &IShellItem2, size: i32) -> Option<(Vec<u32>, i32)> {
    let (mut px, w, h) = bitmap(&item.cast().ok()?, size, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)?;
    if w == h {
        lift(&mut px, accent());
    }
    trim(&px, w, h)
}
unsafe fn bitmap(from: &IShellItemImageFactory, size: i32, how: SIIGBF) -> Option<(Vec<u32>, i32, i32)> {
    let bmp = from.GetImage(Size { cx: size, cy: size }, how).ok()?.0;
    let mut info: BITMAP = zeroed();
    GetObjectW(bmp, size_of::<BITMAP>() as i32, (&mut info as *mut BITMAP).cast());
    let (w, h) = (info.bmWidth, info.bmHeight);
    let mut head: BITMAPINFO = zeroed();
    head.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..zeroed() };
    let mut px = vec![0u32; (w * h).max(0) as usize];
    let dc = GetDC(null_mut());
    GetDIBits(dc, bmp, 0, h as u32, px.as_mut_ptr().cast(), &mut head, DIB_RGB_COLORS);
    ReleaseDC(null_mut(), dc);
    DeleteObject(bmp);
    Some((px, w, h))
}
/// Calls a method of a scripting object by its name.
unsafe fn call(on: &IDispatch, name: &str, with: &[&str]) -> windows::core::Result<VARIANT> {
    let (name, mut id) = (HSTRING::from(name), 0);
    on.GetIDsOfNames(&GUID::zeroed(), &PCWSTR(name.as_ptr()), 1, 0, &mut id)?;
    let mut with: Vec<VARIANT> = with.iter().rev().map(|&s| s.into()).collect(); // the last one first
    let all = DISPPARAMS { rgvarg: with.as_mut_ptr(), cArgs: with.len() as u32, ..Default::default() };
    let mut out = VARIANT::default();
    on.Invoke(id, &GUID::zeroed(), 0, DISPATCH_METHOD, &all, Some(&mut out), None, None)?;
    Ok(out)
}
/// A song file: where it is, its title and artist.
type Song = (PathBuf, String, String);
/// Song files the index of Windows knows, by a condition in its SQL.
unsafe fn songs(which: &str) -> windows::core::Result<Vec<Song>> {
    let db: IDispatch = CoCreateInstance(&CLSIDFromProgID(windows::core::w!("ADODB.Connection"))?, None, CLSCTX_INPROC_SERVER)?;
    call(&db, "Open", &["Provider=Search.CollatorDSO;Extended Properties='Application=Windows';"])?;
    let rows = call(&db, "Execute", &[&format!("SELECT TOP 8 System.ItemUrl, System.Title, System.Music.DisplayArtist FROM SystemIndex WHERE System.Kind = 'music' AND {which}")])?;
    let rows = IDispatch::try_from(&rows)?;
    let text = BSTR::try_from(&call(&rows, "GetString", &[])?)?.to_string(); // fails when there are none
    Ok(rows_of(&text))
}
fn rows_of(text: &str) -> Vec<Song> {
    let row = |l: &str| {
        let mut parts = l.split('\t');
        let path: PathBuf = parts.next()?.trim().strip_prefix("file:")?.replace('/', "\\").into();
        let mut text = || parts.next().unwrap_or_default().trim().to_string();
        let title = Some(text()).filter(|t| !t.is_empty()).or_else(|| Some(path.file_stem()?.to_string_lossy().into()))?;
        Some((path, title, text()))
    };
    text.split('\r').filter_map(row).collect()
}
/// The one song all these files are; nothing if they are different ones.
fn only(all: Vec<Song>) -> Option<Song> {
    let same = all.windows(2).all(|p| p[0].1.to_lowercase() == p[1].1.to_lowercase());
    all.into_iter().next().filter(|_| same)
}
#[test]
fn knows_one_song_from_several() {
    let all = rows_of("file:C:/a/One.mp3\tSong\tMe\rfile:C:/b/Two.wav\t\t\r");
    assert_eq!(all[0], (r"C:\a\One.mp3".into(), "Song".into(), "Me".into()));
    assert_eq!(all[1].1, "Two", "a file without tags has its name");
    assert!(only(all.clone()).is_none() && only(vec![]).is_none());
    assert_eq!(only(vec![all[0].clone(), all[0].clone()]).unwrap().1, "Song");
}
/// Asks the index in a thread of its own, and not for long: a sleeping disk must not stop the music.
fn ask<T: Send + 'static>(what: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let _ = tx.send(what());
    });
    rx.recv_timeout(Duration::from_secs(4)).ok()?
}
/// Title, artist and cover of the song of exactly this length, in 100 ns. Media Player at times
/// tells nothing else, and the index has the same number to the last digit.
pub fn by_length(ticks: i64) -> Option<(String, String, Vec<u8>)> {
    ask(move || unsafe {
        let (path, title, artist) = only(songs(&format!("System.Media.Duration = {ticks}")).ok()?)?;
        Some((title, artist, art(&path).unwrap_or_default()))
    })
}
/// The cover inside the song's own file, as a .bmp, for players that show none to Windows.
/// Nothing leaves the computer.
pub fn cover(title: &str, artist: &str) -> Option<Vec<u8>> {
    let (title, artist) = (title.to_string(), artist.to_string());
    ask(move || unsafe {
        let safe = title.replace('\'', "''");
        // One of several artists is enough.
        let first = artist.split([',', ';', '&']).next().unwrap_or_default().replace('\'', "''").replace('"', " ");
        let tagged = if first.trim().is_empty() { vec![] } else {
            songs(&format!("System.Title = '{safe}' AND CONTAINS(System.Music.Artist, '\"{}\"')", first.trim())).unwrap_or_default()
        };
        // Players call a file without tags by its name.
        let named = || {
            let mut all = songs(&format!("System.FileName LIKE '{safe}.%'")).unwrap_or_default();
            all.retain(|p| p.0.file_stem().is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(&title)));
            all
        };
        tagged.iter().find_map(|p| art(&p.0)).or_else(|| named().iter().find_map(|p| art(&p.0)))
    })
}
unsafe fn art(song: &std::path::Path) -> Option<Vec<u8>> {
    let from: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(song), None).ok()?;
    let (px, w, h) = bitmap(&from, 256, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).filter(|a| !a.0.is_empty())?;
    let mut out = b"BM".to_vec();
    for v in [54 + px.len() as i32 * 4, 0, 54, 40, w, -h, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    out.extend(px.iter().flat_map(|p| p.to_le_bytes()));
    Some(out)
}
/// The icon a window carries itself, for programs the shell knows nothing about.
unsafe fn own_icon(h: HWND) -> Option<(Vec<u32>, i32)> {
    let mut icon = 0;
    SendMessageTimeoutW(h, WM_GETICON, ICON_BIG as _, 0, SMTO_ABORTIFHUNG, 50, &mut icon);
    if icon == 0 {
        icon = GetClassLongPtrW(h, GCLP_HICON);
    }
    if icon == 0 {
        return None;
    }
    drawn(icon as HICON, 48)
}
unsafe fn drawn(icon: HICON, size: i32) -> Option<(Vec<u32>, i32)> {
    let mut c = Canvas::new(size, size);
    DrawIconEx(c.dc, 0, 0, icon, size, size, 0, null_mut(), DI_NORMAL);
    let px = c.pixels();
    if px.iter().all(|p| p >> 24 == 0) {
        px.iter_mut().filter(|p| **p != 0).for_each(|p| *p |= 0xff000000); // an old icon without opacity
    }
    trim(px, size, size)
}
/// For the icons of the tray.
pub unsafe fn icon_tile(icon: HICON) -> Option<Vec<u32>> {
    drawn(icon, 32).map(|(px, side)| bake(&px, side))
}

// ---------- programs ----------
unsafe fn pin(path: &std::path::Path) -> Option<Program> {
    let open = path.to_string_lossy().into_owned();
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
    link.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(&*open), STGM_READ).ok()?;
    let mut b = [0u16; 1024];
    let _ = link.GetPath(&mut b, null_mut(), 0);
    let mut exe = String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0)?]);
    if exe.is_empty() {
        // The File Explorer pin points at a shell folder, not at a file.
        exe = std::env::var("SystemRoot").unwrap_or_default() + "\\explorer.exe";
    }
    let id = link.cast().ok().and_then(|s| property(&s, &APP_ID)).unwrap_or_default();
    let shown = item(&open)?;
    let name = shown.GetDisplayName(SIGDN_NORMALDISPLAY).ok().and_then(|p| taken(p)).unwrap_or_default();
    let name = name.trim_end_matches(".lnk").to_string();
    let (px, side) = item(&exe).and_then(|i| picture(&i)).or_else(|| picture(&shown))?;
    Some(Program { name, open, tile: Arc::new(bake(&px, side)), windows: vec![], id, exe })
}
/// Pinned programs in the order of the real taskbar.
// ponytail: Store apps pinned to the taskbar have no shortcut file and appear only while running.
unsafe fn pins(known: &mut HashMap<PathBuf, Option<Program>>) -> Vec<Program> {
    let base = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default());
    let dir = base.join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
    let mut order = vec![0u8; 1 << 18];
    let mut n = order.len() as u32;
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Taskband");
    let e = RegGetValueW(HKEY_CURRENT_USER, key, w!("FavoritesResolve"), RRF_RT_REG_BINARY, null_mut(), order.as_mut_ptr().cast(), &mut n);
    order.truncate(if e == 0 { n as usize } else { 0 });
    let rank = |p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        order.windows(name.len().max(1)).position(|w| w == name).unwrap_or(usize::MAX)
    };
    let mut links: Vec<PathBuf> = dir.read_dir().into_iter().flatten().flatten().map(|f| f.path()).collect();
    links.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")));
    links.sort_by_cached_key(rank);
    links.iter().filter_map(|p| known.entry(p.clone()).or_insert_with(|| pin(p)).clone()).collect()
}
fn belongs(p: &Program, id: &str, exe: &str) -> bool {
    // Web apps run inside the browser's own file, yet are programs of their own.
    let web = |s: &str| s.contains("_crx_");
    if !id.is_empty() && !p.id.is_empty() && (web(id) || web(&p.id) || exe.is_empty()) {
        return p.id == id;
    }
    (!id.is_empty() && p.id == id) || (!exe.is_empty() && p.exe.eq_ignore_ascii_case(exe))
}
/// Whether the player that Windows calls app is the program with this id and file.
pub fn plays(app: &str, id: &str, exe: &str) -> bool {
    let file = exe.rsplit('\\').next().unwrap_or_default().to_lowercase();
    let app = app.to_lowercase();
    if app.is_empty() {
        return false;
    }
    // Store apps are Name_publisher!App and live in a folder Name_version_publisher.
    let store = app.split_once('!').and_then(|(family, _)| family.split_once('_'));
    app == id.to_lowercase()
        || !file.is_empty() && (app == file || app == exe.to_lowercase() || file.strip_suffix(".exe") == app.split('.').next())
        || store.is_some_and(|(name, _)| exe.to_lowercase().contains(&format!("\\{name}_")))
}
/// The same for a process that makes sound: some ids are known only from the program's window.
pub fn heard(app: &str, exe: &str, programs: &[Program]) -> bool {
    plays(app, "", exe) || !exe.is_empty() && programs.iter().any(|p| p.exe.eq_ignore_ascii_case(exe) && plays(app, &p.id, &p.exe))
}
#[test]
fn finds_the_player() {
    let edge = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
    assert!(plays("MSEdge", "", edge) && plays("Spotify.exe", "", r"C:\x\Spotify.exe"));
    assert!(plays("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic", "", r"C:\Program Files\WindowsApps\Microsoft.ZuneMusic_11.2_x64__8wekyb3d8bbwe\Music.exe"));
    assert!(!plays("MSEdge", "Chrome", r"C:\x\chrome.exe") && !plays("", "", "") && !plays("MSEdge", "", ""));
    let fox = Program { id: "308046B0AF4A39CB".into(), exe: r"C:\f\firefox.exe".into(), ..Default::default() };
    assert!(heard("308046B0AF4A39CB", r"C:\f\Firefox.exe", std::slice::from_ref(&fox)) && !heard("308046B0AF4A39CB", edge, &[fox]));
}
unsafe fn meet(h: HWND, id: String, exe: String) -> Program {
    let store = (!id.is_empty()).then(|| format!("shell:AppsFolder\\{id}"));
    let known = store.and_then(|s| item(&s).map(|i| (s, i)));
    let (open, shown) = match known {
        Some((s, i)) => (s, Some(i)),
        None => (exe.clone(), item(&exe)),
    };
    let from_exe = open == exe;
    let name = shown.as_ref().and_then(|i| {
        let about = if from_exe { i.GetString(&DESCRIPTION).ok().and_then(|p| taken(p)) } else { None };
        about.filter(|s| !s.trim().is_empty()).or_else(|| i.GetDisplayName(SIGDN_NORMALDISPLAY).ok().and_then(|p| taken(p)))
    });
    let art = shown.as_ref().and_then(|i| picture(i)).or_else(|| own_icon(h));
    let (px, side) = art.unwrap_or_else(|| (vec![0; 1], 1));
    Program { name: name.unwrap_or_else(|| title(h)), open, tile: Arc::new(bake(&px, side)), windows: vec![], id, exe }
}
#[derive(Default)]
pub struct Shell {
    links: HashMap<PathBuf, Option<Program>>,
    others: Vec<Program>, // not pinned, in order of appearance
}
impl Shell {
    pub unsafe fn programs(&mut self) -> Vec<Program> {
        let mut all = pins(&mut self.links);
        let pinned = all.len();
        all.append(&mut self.others);
        let mut windows = windows_on_top_first();
        windows.sort_by_cached_key(|&h| born(h)); // the same places after every start of the dock
        for h in windows {
            let store: Option<IPropertyStore> = SHGetPropertyStoreForWindow(Handle(h)).ok();
            let id = store.and_then(|s| property(&s, &APP_ID)).unwrap_or_default();
            let mut exe = exe_of(h);
            if exe.to_lowercase().ends_with("applicationframehost.exe") {
                exe.clear(); // every Store app shares it
            }
            if id.is_empty() && exe.is_empty() {
                exe = title(h); // protected process: better its own tile than none
            }
            let i = all.iter().position(|p| belongs(p, &id, &exe)).unwrap_or_else(|| {
                all.push(meet(h, id, exe));
                all.len() - 1
            });
            all[i].windows.push(h as isize);
        }
        // Stacking order changes with every click, handles do not.
        all.iter_mut().for_each(|p| p.windows.sort());
        let mut i = 0;
        all.retain(|p| {
            i += 1;
            i <= pinned || !p.windows.is_empty()
        });
        self.others = all[pinned..].iter().map(|p| Program { windows: vec![], ..p.clone() }).collect();
        all
    }
}
/// How often each program was started, as Windows counts it for its own Start menu.
unsafe fn habits() -> HashMap<String, u32> {
    let mut out = HashMap::new();
    let base = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist\\";
    for id in ["{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}", "{F4E57C4B-2036-45F0-A9AB-443BCFE33D9F}"] {
        let mut key = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide(&format!("{base}{id}\\Count")).as_ptr(), 0, KEY_READ, &mut key) != 0 {
            continue;
        }
        for i in 0.. {
            let (mut name, mut n, mut data, mut size) = ([0u16; 1024], 1024, [0u8; 256], 256);
            let e = RegEnumValueW(key, i, name.as_mut_ptr(), &mut n, null(), null_mut(), data.as_mut_ptr(), &mut size);
            if e == ERROR_NO_MORE_ITEMS {
                break;
            }
            if e != 0 || size < 8 {
                continue;
            }
            // Names are stored in ROT13.
            let name = String::from_utf16_lossy(&name[..n as usize]);
            let name = name.chars().map(|c| match c {
                'a'..='z' => ((c as u8 - b'a' + 13) % 26 + b'a') as char,
                'A'..='Z' => ((c as u8 - b'A' + 13) % 26 + b'A') as char,
                c => c,
            });
            let (name, count) = (name.collect::<String>().to_lowercase(), u32::from_le_bytes(data[4..8].try_into().unwrap()));
            // Shortcuts are listed by path; their file name is the name in the menu.
            if let Some(short) = name.strip_suffix(".lnk").and_then(|n| n.rsplit('\\').next()) {
                let best = out.entry(short.to_string()).or_insert(0);
                *best = count.max(*best);
            }
            out.insert(name, count);
        }
        RegCloseKey(key);
    }
    out
}
/// Everything in the Start menu, two rows of favourites first, then by name.
unsafe fn installed() -> windows::core::Result<Vec<Program>> {
    let folder: IShellItem = SHCreateItemFromParsingName(&HSTRING::from("shell:AppsFolder"), None)?;
    let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
    let (habits, mut all) = (habits(), vec![]);
    loop {
        let mut one = [None];
        let mut n = 0;
        if items.Next(&mut one, Some(&mut n)).is_err() || n == 0 {
            break;
        }
        let Some(i) = one[0].take() else { break };
        let text = |how| i.GetDisplayName(how).ok().and_then(|p| taken(p));
        let (Some(name), Some(id)) = (text(SIGDN_NORMALDISPLAY), text(SIGDN_PARENTRELATIVEPARSING)) else { continue };
        let low = name.to_lowercase();
        // Uninstallers, manuals and web links are not programs.
        let noise = ["uninstall", "удалить", "деинстал", "readme", "release notes"].iter().any(|w| low.contains(w))
            || id.starts_with("http") || [".url", ".chm", ".txt", ".html", ".pdf"].iter().any(|e| id.to_lowercase().ends_with(e));
        if !noise {
            let used = habits.get(&id.to_lowercase()).max(habits.get(&low)).copied().unwrap_or(0);
            all.push((used, low, Program { name, open: format!("shell:AppsFolder\\{id}"), id, ..Default::default() }));
        }
    }
    all.sort_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)));
    all.dedup_by(|b, a| a.1 == b.1);
    all.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let often = all.iter().take(12).filter(|a| a.0 > 1).count();
    all[often..].sort_by(|a, b| a.1.cmp(&b.1));
    Ok(all.into_iter().map(|a| a.2).collect())
}
/// Programs every Windows has, for the previews.
pub unsafe fn usual() -> Vec<Program> {
    let all = [
        ("File Explorer", r"C:\Windows\explorer.exe"),
        ("Microsoft Edge", r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
        ("Notepad", r"C:\Windows\System32\notepad.exe"),
        ("Paint", r"C:\Windows\System32\mspaint.exe"),
        ("Calculator", r"C:\Windows\System32\calc.exe"),
        ("Command Prompt", r"C:\Windows\System32\cmd.exe"),
        ("Task Manager", r"C:\Windows\System32\Taskmgr.exe"),
        ("Snipping Tool", r"C:\Windows\System32\SnippingTool.exe"),
        ("Media Player", r"C:\Program Files\Windows Media Player\wmplayer.exe"),
        ("WordPad", r"C:\Program Files\Windows NT\Accessories\wordpad.exe"),
        ("PowerShell", r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
        ("Control Panel", r"C:\Windows\System32\control.exe"),
        ("Magnifier", r"C:\Windows\System32\Magnify.exe"),
        ("Character Map", r"C:\Windows\System32\charmap.exe"),
        ("On-Screen Keyboard", r"C:\Windows\System32\osk.exe"),
        ("Registry Editor", r"C:\Windows\regedit.exe"),
        ("Disk Cleanup", r"C:\Windows\System32\cleanmgr.exe"),
        ("Defragment", r"C:\Windows\System32\dfrgui.exe"),
        ("System Info", r"C:\Windows\System32\msinfo32.exe"),
        ("Remote Desktop", r"C:\Windows\System32\mstsc.exe"),
        ("Steps Recorder", r"C:\Windows\System32\psr.exe"),
        ("Narrator", r"C:\Windows\System32\Narrator.exe"),
        ("Resource Monitor", r"C:\Windows\System32\perfmon.exe"),
        ("Fax and Scan", r"C:\Windows\System32\WFS.exe"),
    ];
    let icon = |path| item(path).and_then(|i| picture(&i));
    all.iter()
        .filter_map(|&(name, path)| {
            let (px, side) = icon(path)?;
            Some(Program { name: name.into(), tile: Arc::new(bake(&px, side)), ..Default::default() })
        })
        .collect()
}
pub fn watch_installed() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let mut tiles: HashMap<String, Arc<Vec<u32>>> = HashMap::new();
        loop {
            let mut all = installed().unwrap_or_default();
            all.iter_mut().for_each(|p| p.tile = tiles.get(&p.id).cloned().unwrap_or_default());
            let publish = |all: &Vec<Program>| {
                let mut s = SHARED.lock().unwrap();
                if *s.apps != *all {
                    s.apps = Arc::new(all.clone());
                }
            };
            publish(&all);
            let mut last = Instant::now();
            for i in 0..all.len() {
                if !tiles.contains_key(&all[i].id) {
                    let art = item(&all[i].open).and_then(|x| picture(&x));
                    let (px, side) = art.unwrap_or_else(|| (vec![0; 1], 1));
                    all[i].tile = Arc::new(bake(&px, side));
                    tiles.insert(all[i].id.clone(), all[i].tile.clone());
                }
                if last.elapsed() > Duration::from_millis(500) {
                    publish(&all);
                    last = Instant::now();
                }
            }
            publish(&all);
            thread::sleep(Duration::from_secs(60)); // newly installed programs
        }
    }
}
fn network() -> Net {
    let Ok(p) = NetworkInformation::GetInternetConnectionProfile() else { return Net::Off };
    if p.IsWlanConnectionProfile() != Ok(true) {
        return Net::Wire;
    }
    Net::Wifi(p.GetSignalBars().and_then(|b| b.Value()).unwrap_or(5))
}
pub fn watch_shell() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let mut shell = Shell::default();
        let mut net = Net::Off;
        for turn in 0u32.. {
            if turn.is_multiple_of(16) {
                net = network();
            }
            let programs = shell.programs();
            let mut s = SHARED.lock().unwrap();
            (s.programs, s.net) = (programs, net);
            drop(s);
            thread::sleep(Duration::from_millis(250));
        }
    }
}
#[test]
fn plates_come_off() {
    let mut px = vec![0xffe81123u32; 256];
    (px[100], px[101]) = (0xffffffff, 0xff000000);
    let mut other = px.clone();
    lift(&mut px, 0xe81123);
    assert_eq!((px[0], px[100], px[101]), (0, 0xffffffff, 0xff000000));
    lift(&mut other, 0x0078d7);
    assert_eq!(other[0], 0xffe81123, "a program's own red stays");
}
#[test]
fn icons_get_one_shape() {
    // A loose dot in a corner is centred and gets no plate; a solid square fills the tile.
    let mut px = vec![0u32; 64 * 64];
    (0..100).for_each(|i| px[(i / 10 * 64 + i % 10) as usize] = 0xffff0000);
    let (dot, side) = trim(&px, 64, 64).unwrap();
    assert_eq!((side, dot[0]), (10, 0xffff0000));
    let mut round = vec![0u32; 100];
    round[55] = 0xff0000ff;
    let at = |t: &[u32], x: i32, y: i32| t[(y * TILE + x) as usize];
    let mid = TILE / 2;
    let (a, b) = (bake(&dot, side), bake(&round, 10));
    assert_eq!((at(&a, 0, 0), at(&b, 0, 0)), (0, 0));
    assert_eq!(at(&a, 9, mid) & 0xff0000, 0xff0000);
    assert_eq!(at(&b, 9, mid), 0, "bare glass around the logo");
    assert!(b.iter().any(|p| p >> 24 > 200 && p & 255 > 200), "the logo itself is there");
}
