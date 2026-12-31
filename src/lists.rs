//! What the lists of the control center show: networks, Bluetooth devices, icons of the
//! Windows tray, keyboard layouts and notifications. Read in a thread of its own while open.
use super::*;
use std::{collections::HashMap, ffi::c_void};
use windows::{
    core::{Interface, Result as Win, HSTRING},
    Devices::{
        Bluetooth::{BluetoothConnectionStatus as Link, BluetoothDevice, BluetoothLEDevice, BluetoothMajorClass},
        Enumeration::DeviceInformation,
    },
    Win32::{
        Media::{Audio::*, KernelStreaming::IKsControl},
        System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED},
    },
    UI::Notifications::{KnownNotificationBindings, Management::*, NotificationKinds},
};
use windows_sys::Win32::{
    NetworkManagement::WiFi::*,
    System::{Diagnostics::Debug::ReadProcessMemory, Memory::*},
};

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Page {
    #[default]
    Main,
    Custom,
    Wifi,
    Blue,
    Tray,
    Lang,
    Date,
    News,
}
/// What a click on a row does.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Click {
    #[default]
    Go,
    Password,
    Elsewhere, // only Windows can do it
    Nothing,
}
#[derive(Clone, PartialEq, Default, Debug)]
pub struct Row {
    pub glyph: &'static str,
    pub tile: Arc<Vec<u32>>, // instead of the glyph
    pub name: String,
    pub note: String,
    pub on: bool,
    pub click: Click,
    pub id: String,
}
pub enum Ask {
    Look(Page),
    Join(String, Option<String>), // network, password
    Leave,
    Blue(String, bool),
    Drop(String),
    Clear,
}
/// Reads the page that is open and does what is asked.
pub fn watch(asks: Receiver<Ask>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut page = Page::Main;
        let mut air = Air::open();
        let mut busy: HashMap<String, (bool, Instant)> = HashMap::new(); // devices on their way
        let mut tiles = HashMap::new();
        let mut dropped: HashMap<String, Instant> = HashMap::new();
        loop {
            let wait = match page {
                Page::Wifi | Page::Blue | Page::News => 1200,
                Page::Tray => 700,
                _ => u32::MAX as u64,
            };
            match asks.recv_timeout(Duration::from_millis(wait)) {
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                Err(_) => (),
                Ok(Ask::Look(p)) => page = p,
                Ok(Ask::Join(id, password)) => air.join(&id, password.as_deref()),
                Ok(Ask::Leave) => air.leave(),
                Ok(Ask::Blue(id, on)) => {
                    busy.insert(id.clone(), (on, Instant::now()));
                    thread::spawn(move || {
                        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                        for c in speakers().unwrap_or_default().into_iter().filter(|c| c.0.contains(&id)) {
                            let _ = link(&c.1, on);
                        }
                    });
                }
                Ok(Ask::Drop(id)) => {
                    remove(&id);
                    dropped.insert(id, Instant::now());
                }
                // One by one: ClearNotifications leaves those of Windows Security.
                Ok(Ask::Clear) => {
                    for r in news().unwrap_or_default() {
                        remove(&r.id);
                        dropped.insert(r.id, Instant::now());
                    }
                }
            }
            let rows = match page {
                Page::Wifi => air.rows(),
                Page::Blue => {
                    let mut rows = devices().unwrap_or_default();
                    for r in &mut rows {
                        match busy.get(&r.id) {
                            Some(&(on, at)) if r.on != on && at.elapsed() < Duration::from_secs(12) => {
                                r.note = if on { tr("Connecting…", "Подключение…") } else { tr("Disconnecting…", "Отключение…") }.into();
                            }
                            Some(&(true, at)) if !r.on && at.elapsed() < Duration::from_secs(25) => {
                                r.note = tr("Could not connect", "Не удалось подключиться").into();
                            }
                            _ => drop(busy.remove(&r.id)),
                        }
                    }
                    rows
                }
                Page::Tray => tray(&mut tiles),
                Page::News => {
                    let mut rows = news().unwrap_or_default();
                    dropped.retain(|id, _| rows.iter().any(|r| r.id == *id));
                    settle(&mut rows, |id| dropped.get(id).map(|d| d.elapsed()));
                    rows
                }
                _ => continue,
            };
            SHARED.lock().unwrap().rows = (page, rows);
        }
    }
}
fn number(id: &str) -> u32 {
    id.split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

// ---------- Wi-Fi ----------
struct Found {
    ssid: Vec<u8>,
    profile: String,
    bars: u32, // 1 to 4
    safe: bool,
    auth: i32,
    cipher: i32,
    on: bool,
}
struct Air {
    h: HANDLE,
    card: Option<windows_sys::core::GUID>,
    scanned: Option<Instant>,
    trying: Option<(Vec<u8>, Instant, bool)>, // network, since, its profile is new
    failed: Option<Vec<u8>>,
}
fn text16(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())])
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect()
}
/// Names of the protection in a profile, if it is one with a password.
fn protection(auth: i32, cipher: i32) -> Option<(&'static str, &'static str)> {
    let how = match auth {
        DOT11_AUTH_ALGO_WPA_PSK => "WPAPSK",
        DOT11_AUTH_ALGO_RSNA_PSK => "WPA2PSK",
        DOT11_AUTH_ALGO_WPA3_SAE => "WPA3SAE",
        _ => return None,
    };
    Some((how, if cipher == DOT11_CIPHER_ALGO_TKIP { "TKIP" } else { "AES" }))
}
fn profile(ssid: &[u8], lock: Option<(&str, &str, &str)>) -> String {
    let (how, code, key) = match lock {
        Some((how, code, key)) => (how, code, format!("<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", tasks::xml(key))),
        None => ("open", "none", String::new()),
    };
    format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{}</name>\
         <SSIDConfig><SSID><hex>{}</hex></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode>\
         <MSM><security><authEncryption><authentication>{how}</authentication><encryption>{code}</encryption><useOneX>false</useOneX></authEncryption>{key}</security></MSM></WLANProfile>",
        tasks::xml(&String::from_utf8_lossy(ssid)), hex(ssid),
    )
}
impl Air {
    unsafe fn open() -> Self {
        let (mut h, mut v) = (null_mut(), 0);
        WlanOpenHandle(2, null(), &mut v, &mut h);
        Self { h, card: None, scanned: None, trying: None, failed: None }
    }
    unsafe fn found(&mut self) -> Vec<Found> {
        let mut cards = null_mut();
        if WlanEnumInterfaces(self.h, null(), &mut cards) != 0 {
            return vec![];
        }
        let n = (*cards).dwNumberOfItems as usize;
        self.card = std::slice::from_raw_parts((*cards).InterfaceInfo.as_ptr(), n).first().map(|c| c.InterfaceGuid);
        WlanFreeMemory(cards.cast());
        let Some(card) = self.card else { return vec![] };
        if self.scanned.is_none_or(|s| s.elapsed() > Duration::from_secs(10)) {
            WlanScan(self.h, &card, null(), null(), null());
            self.scanned = Some(Instant::now());
        }
        let mut list = null_mut();
        if WlanGetAvailableNetworkList(self.h, &card, 0, null(), &mut list) != 0 {
            return vec![];
        }
        let all = std::slice::from_raw_parts((*list).Network.as_ptr(), (*list).dwNumberOfItems as usize);
        let mut out: Vec<Found> = vec![];
        for n in all {
            let ssid = n.dot11Ssid.ucSSID[..n.dot11Ssid.uSSIDLength.min(32) as usize].to_vec();
            let f = Found {
                profile: text16(&n.strProfileName),
                bars: (n.wlanSignalQuality.min(99) / 25) + 1,
                safe: n.bSecurityEnabled != 0,
                auth: n.dot11DefaultAuthAlgorithm,
                cipher: n.dot11DefaultCipherAlgorithm,
                on: n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                ssid,
            };
            if f.ssid.is_empty() {
                continue; // hidden
            }
            // A network with a profile comes twice: with it and without.
            match out.iter_mut().find(|o| o.ssid == f.ssid) {
                Some(o) if (f.on, !f.profile.is_empty()) > (o.on, !o.profile.is_empty()) => *o = f,
                Some(_) => (),
                None => out.push(f),
            }
        }
        WlanFreeMemory(list.cast());
        out.sort_by_key(|f| (!f.on, f.profile.is_empty(), 4 - f.bars, f.ssid.clone()));
        out
    }
    unsafe fn rows(&mut self) -> Vec<Row> {
        let all = self.found();
        if let Some((ssid, since, new)) = self.trying.clone() {
            if all.iter().any(|f| f.on && f.ssid == ssid) {
                self.trying = None;
            } else if since.elapsed() > Duration::from_secs(15) {
                if let (true, Some(card)) = (new, self.card) {
                    // A wrong password must not stay behind.
                    WlanDeleteProfile(self.h, &card, wide(&String::from_utf8_lossy(&ssid)).as_ptr(), null());
                }
                (self.trying, self.failed) = (None, Some(ssid));
            }
        }
        let row = |f: Found| {
            let (known, failed) = (!f.profile.is_empty(), self.failed.as_ref() == Some(&f.ssid));
            let trying = self.trying.as_ref().is_some_and(|t| t.0 == f.ssid);
            let note = match () {
                _ if trying => tr("Connecting…", "Подключение…"),
                _ if f.on => tr("Connected", "Подключено"),
                _ if failed => tr("Could not connect", "Не удалось подключиться"),
                _ if known => tr("Saved", "Сохранена"),
                _ if f.safe => tr("Secured", "Защищена"),
                _ => tr("Open", "Открытая"),
            };
            let click = match () {
                _ if f.on || trying => Click::Nothing,
                _ if known && !failed || !f.safe && f.auth == DOT11_AUTH_ALGO_80211_OPEN => Click::Go,
                _ if protection(f.auth, f.cipher).is_some() => Click::Password,
                _ => Click::Elsewhere,
            };
            Row {
                glyph: ["\u{E872}", "\u{E873}", "\u{E874}", "\u{E701}"][f.bars as usize - 1],
                name: String::from_utf8_lossy(&f.ssid).into(),
                note: note.into(),
                on: f.on,
                click,
                id: hex(&f.ssid),
                ..Row::default()
            }
        };
        all.into_iter().map(row).collect()
    }
    unsafe fn join(&mut self, id: &str, password: Option<&str>) {
        let Some(f) = self.found().into_iter().find(|f| hex(&f.ssid) == id) else { return };
        let Some(card) = self.card else { return };
        let (mut name, new) = (f.profile.clone(), f.profile.is_empty());
        if new || password.is_some() {
            let lock = password.and_then(|p| protection(f.auth, f.cipher).map(|(how, code)| (how, code, p)));
            let mut why = 0;
            if WlanSetProfile(self.h, &card, 0, wide(&profile(&f.ssid, lock)).as_ptr(), null(), 1, null(), &mut why) != 0 {
                self.failed = Some(f.ssid);
                return;
            }
            name = String::from_utf8_lossy(&f.ssid).into();
        }
        let name = wide(&name);
        let how = WLAN_CONNECTION_PARAMETERS { wlanConnectionMode: wlan_connection_mode_profile, strProfile: name.as_ptr(), pDot11Ssid: null_mut(), pDesiredBssidList: null_mut(), dot11BssType: dot11_BSS_type_infrastructure, dwFlags: 0 };
        WlanConnect(self.h, &card, &how, null());
        (self.failed, self.trying) = (None, Some((f.ssid, Instant::now(), new)));
    }
    unsafe fn leave(&mut self) {
        if let Some(card) = self.card {
            WlanDisconnect(self.h, &card, null());
        }
        self.trying = None;
    }
}

// ---------- Bluetooth ----------
/// Sound devices of Bluetooth: the path of each, with the address in it, and what connects it.
unsafe fn speakers() -> Win<Vec<(String, IKsControl)>> {
    let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let ends = all.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATEMASK_ALL))?;
    let one = |i: u32| -> Win<(String, IKsControl)> {
        let map: IDeviceTopology = ends.Item(i)?.Activate(CLSCTX_ALL, None)?;
        let far: IPart = map.GetConnector(0)?.GetConnectedTo()?.cast()?;
        let id = far.GetTopologyObject()?.GetDeviceId()?;
        let path = id.to_string().unwrap_or_default().to_lowercase();
        let device = all.GetDevice(id);
        CoTaskMemFree(Some(id.0 as *const _));
        Ok((path, device?.Activate(CLSCTX_ALL, None)?))
    };
    Ok((0..ends.GetCount()?).filter_map(|i| one(i).ok()).filter(|c| c.0.contains("bth")).collect())
}
unsafe fn link(c: &IKsControl, on: bool) -> Win<()> {
    #[repr(C)]
    struct Property(windows::core::GUID, u32, u32);
    // KSPROPSETID_BtAudio, reconnect or disconnect once, "get" is what makes it happen
    let p = Property(windows::core::GUID::from_u128(0x7fa06c40_b8f6_4c7e_8556_e8c33a12e54d), !on as u32, 1);
    c.KsProperty((&p as *const Property).cast(), size_of::<Property>() as u32, null_mut(), 0, &mut 0)
}
fn devices() -> Win<Vec<Row>> {
    let sound = unsafe { speakers() }.unwrap_or_default();
    let mut out: Vec<Row> = vec![];
    for low in [false, true] {
        let which = if low { BluetoothLEDevice::GetDeviceSelectorFromPairingState(true) } else { BluetoothDevice::GetDeviceSelectorFromPairingState(true) }?;
        for d in DeviceInformation::FindAllAsyncAqsFilter(&which)?.get()? {
            let id = d.Id()?;
            let address = id.to_string().rsplit('-').next().unwrap_or_default().replace(':', "").to_lowercase();
            let (state, ears) = if low {
                (BluetoothLEDevice::FromIdAsync(&id)?.get().and_then(|d| d.ConnectionStatus()), false)
            } else {
                let d = BluetoothDevice::FromIdAsync(&id)?.get();
                let class = d.as_ref().ok().and_then(|d| d.ClassOfDevice().ok()?.MajorClass().ok());
                (d.and_then(|d| d.ConnectionStatus()), class == Some(BluetoothMajorClass::AudioVideo))
            };
            if out.iter().any(|r| r.id == address) {
                continue;
            }
            let on = state == Ok(Link::Connected);
            out.push(Row {
                glyph: if ears { "\u{E7F6}" } else { "\u{E702}" },
                name: d.Name()?.to_string(),
                note: if on { tr("Connected", "Подключено") } else { tr("Paired", "Сопряжено") }.into(),
                on,
                // Windows can call only sound devices; the others come by themselves.
                click: if sound.iter().any(|s| s.0.contains(&address)) { Click::Go } else { Click::Nothing },
                id: address,
                ..Row::default()
            });
        }
    }
    out.sort_by_key(|r| (!r.on, r.click != Click::Go, r.name.to_lowercase()));
    Ok(out)
}

// ---------- the tray ----------
/// The icons Explorer keeps: it has no interface for them, only two toolbars in its memory.
unsafe fn tray(tiles: &mut HashMap<(isize, isize), Arc<Vec<u32>>>) -> Vec<Row> {
    const COUNT: u32 = WM_USER + 24;
    const BUTTON: u32 = WM_USER + 23;
    const TEXT: u32 = WM_USER + 75;
    let child = |of: HWND, class: *const u16| FindWindowExW(of, null_mut(), class, null());
    let shown = child(child(child(child(null_mut(), w!("Shell_TrayWnd")), w!("TrayNotifyWnd")), w!("SysPager")), w!("ToolbarWindow32"));
    let more = child(child(null_mut(), w!("NotifyIconOverflowWindow")), w!("ToolbarWindow32"));
    let mut out = vec![];
    if tiles.len() > 60 {
        tiles.clear();
    }
    for bar in [shown, more].into_iter().filter(|b| !b.is_null()) {
        let ask = |m: u32, w: usize, l: isize| {
            let mut r = 0;
            (SendMessageTimeoutW(bar, m, w, l, SMTO_ABORTIFHUNG, 500, &mut r) != 0).then_some(r as isize)
        };
        let mut pid = 0;
        GetWindowThreadProcessId(bar, &mut pid);
        let shell = OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ, 0, pid);
        if shell.is_null() {
            continue;
        }
        let there = VirtualAllocEx(shell, null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        let read = |from: *const c_void, to: &mut [u64]| ReadProcessMemory(shell, from, to.as_mut_ptr().cast(), size_of_val(to), null_mut()) != 0;
        for i in 0..if there.is_null() { 0 } else { ask(COUNT, 0, 0).unwrap_or(0).min(100) } {
            // TBBUTTON: picture and command, state, data; the data: window, number and message, ?, version, icon
            let (mut b, mut d) = ([0u64; 4], [0u64; 4]);
            if ask(BUTTON, i as usize, there as isize).is_none_or(|ok| ok == 0) || !read(there, &mut b) || !read(b[2] as *const _, &mut d) {
                continue;
            }
            let (window, icon) = (d[0] as isize, d[3] as isize);
            let mut owner = 0;
            GetWindowThreadProcessId(window as HWND, &mut owner);
            // Of Explorer's own ones the dock has network, sound and power.
            if b[1] as u8 & 8 != 0 || owner == 0 || bar == shown && owner == pid {
                continue;
            }
            let mut text = [0u64; 128];
            let long = ask(TEXT, (b[0] >> 32) as usize, there as isize).unwrap_or(-1);
            let name = if long > 0 && long < 500 && read(there, &mut text) {
                text16(&text.iter().flat_map(|t| [0, 16, 32, 48].map(|s| (t >> s) as u16)).collect::<Vec<_>>()[..long as usize])
            } else {
                String::new()
            };
            let name = name.lines().next().unwrap_or_default().trim().to_string();
            let name = if name.is_empty() { shell::exe(owner).rsplit('\\').next().unwrap_or_default().trim_end_matches(".exe").to_string() } else { name };
            let tile = tiles.entry((icon, window)).or_insert_with(|| Arc::new(shell::icon_tile(icon as HICON).unwrap_or_default())).clone();
            out.push(Row { tile, name, id: format!("{window} {} {} {}", d[1] as u32, d[1] >> 32, d[2] >> 32), ..Row::default() });
        }
        if !there.is_null() {
            VirtualFreeEx(shell, there, 0, MEM_RELEASE);
        }
        CloseHandle(shell);
    }
    out
}
/// Tells a tray icon it was clicked, the way Explorer does.
pub unsafe fn poke(id: &str, right: bool, twice: bool, at: POINT) {
    let n: Vec<i64> = id.split(' ').filter_map(|n| n.parse().ok()).collect();
    let [window, uid, message, version] = n[..] else { return };
    let mut pid = 0;
    GetWindowThreadProcessId(window as HWND, &mut pid);
    AllowSetForegroundWindow(pid); // for its menu
    let send = |what: u32| {
        let (w, l) = if version >= 4 {
            ((at.x as u16 as usize) | (at.y as u16 as usize) << 16, what as isize | (uid as isize & 0xffff) << 16)
        } else {
            (uid as usize, what as isize)
        };
        PostMessageW(window as HWND, message as u32, w, l);
    };
    match (right, twice) {
        (true, _) => [WM_RBUTTONDOWN, WM_RBUTTONUP].map(send),
        (_, true) => [WM_LBUTTONDBLCLK, WM_LBUTTONUP].map(send),
        _ => [WM_LBUTTONDOWN, WM_LBUTTONUP].map(send),
    };
    if version >= 3 && !twice {
        send(if right { WM_CONTEXTMENU } else { WM_USER }); // NIN_SELECT
    }
}

// ---------- keyboard layouts ----------
/// Name of a layout, "Русская" or "США - международная". Special ones are found by their number.
unsafe fn board(h: usize) -> Option<String> {
    let high = (h >> 16) as u16;
    let read = |id: &str, what: *const u16| {
        let (mut b, mut n) = ([0u16; 200], 400);
        let key = wide(&format!("SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\{id}"));
        (RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), what, RRF_RT_REG_SZ, null_mut(), b.as_mut_ptr().cast(), &mut n) == 0).then_some(b)
    };
    let mut id = format!("{high:08x}");
    if high & 0xf000 == 0xf000 {
        let mut root = null_mut();
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, w!("SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts"), 0, KEY_READ, &mut root);
        let names = (0..).map_while(|i| {
            let (mut b, mut n) = ([0u16; 32], 32);
            (RegEnumKeyExW(root, i, b.as_mut_ptr(), &mut n, null(), null_mut(), null_mut(), null_mut()) == 0).then(|| text16(&b))
        });
        let mine = |k: &String| read(k, w!("Layout Id")).is_some_and(|v| u16::from_str_radix(&text16(&v), 16) == Ok(high & 0xfff));
        let found = names.into_iter().find(mine);
        RegCloseKey(root);
        id = found?;
    }
    let from = read(&id, w!("Layout Display Name"))?;
    let mut b = [0u16; 200];
    (SHLoadIndirectString(from.as_ptr(), b.as_mut_ptr(), 200, null()) == 0).then(|| text16(&b))
}
/// The layouts of this user; the one the window types with is on.
pub unsafe fn layouts(window: HWND) -> Vec<Row> {
    let mut all = [null_mut(); 32];
    let n = GetKeyboardLayoutList(32, all.as_mut_ptr());
    let now = GetKeyboardLayout(GetWindowThreadProcessId(window, null_mut()));
    let row = |h: &HKL| {
        let h = *h as usize;
        let info = |what: u32| {
            let mut b = [0u16; 128];
            GetLocaleInfoW(h as u32 & 0xffff, what, b.as_mut_ptr(), 128);
            text16(&b)
        };
        let name = info(LOCALE_SLOCALIZEDDISPLAYNAME);
        let name = name.chars().next().map_or(String::new(), |c| c.to_uppercase().collect::<String>() + &name[c.len_utf8()..]);
        Row { name, note: board(h).unwrap_or_default(), on: h == now as usize, id: format!("{h} {}", info(LOCALE_SISO639LANGNAME).to_uppercase()), ..Row::default() }
    };
    all[..n.max(0) as usize].iter().map(row).collect()
}
pub unsafe fn speak(window: HWND, id: &str) {
    let Some(h) = id.split(' ').next().and_then(|h| h.parse::<usize>().ok()) else { return };
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..zeroed() };
    GetGUIThreadInfo(GetWindowThreadProcessId(window, null_mut()), &mut info);
    let to = if info.hwndFocus.is_null() { window } else { info.hwndFocus };
    PostMessageW(to, WM_INPUTLANGCHANGEREQUEST, 0, h as LPARAM);
}

// ---------- notifications ----------
fn remove(id: &str) {
    let _ = UserNotificationListener::Current().and_then(|l| l.RemoveNotification(number(id)));
}
/// What was just removed is out of sight; what Windows still has after a while says so.
fn settle(rows: &mut Vec<Row>, dropped: impl Fn(&str) -> Option<Duration>) {
    rows.retain_mut(|r| match dropped(&r.id) {
        Some(d) if d < Duration::from_secs(3) => false,
        Some(_) => {
            r.note = tr("Windows did not remove it", "Windows не удалила его").into();
            true
        }
        None => true,
    });
}
/// What opens the program of a notification. The parts of Windows itself are not among the
/// programs: for those it is the action center, where the message can be clicked.
pub fn opener(app: &str, known: bool) -> String {
    match app {
        "Windows.Defender.SecurityCenter" => "windowsdefender:".into(),
        _ if known => format!("shell:AppsFolder\\{app}"),
        _ => "ms-actioncenter:".into(),
    }
}
/// The newest first. Needs the user's leave, which Windows gives desktop programs by itself.
fn news() -> Win<Vec<Row>> {
    let ear = UserNotificationListener::Current()?;
    if ear.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
        ear.RequestAccessAsync()?.get()?;
    }
    let apps = SHARED.lock().unwrap().apps.clone();
    let mut out = vec![];
    for n in ear.GetNotificationsAsync(NotificationKinds::Toast)?.get()? {
        let one = || -> Win<(i64, Row)> {
            let app = n.AppInfo();
            let id = app.as_ref().ok().and_then(|a| a.AppUserModelId().ok()).unwrap_or_default().to_string();
            let from = app.and_then(|a| a.DisplayInfo()?.DisplayName()).unwrap_or_default().to_string();
            let words = n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?.GetTextElements()?;
            let mut words = words.into_iter().filter_map(|w| w.Text().ok()).map(|w: HSTRING| w.to_string().split_whitespace().collect::<Vec<_>>().join(" ")).filter(|w| !w.is_empty());
            let name = words.next().unwrap_or_else(|| from.clone());
            let rest = words.collect::<Vec<_>>().join(" ");
            let note = if from.is_empty() || rest.is_empty() { format!("{from}{rest}") } else { format!("{from} · {rest}") };
            let tile = apps.iter().find(|p| !id.is_empty() && (p.id == id || p.open.ends_with(&id))).map(|p| p.tile.clone()).unwrap_or_default();
            Ok((n.CreationTime()?.UniversalTime, Row { glyph: "\u{E7E7}", tile, name, note, id: format!("{} {id}", n.Id()?), ..Row::default() }))
        };
        out.extend(one());
    }
    out.sort_by_key(|n| -n.0);
    Ok(out.into_iter().map(|n| n.1).collect())
}

/// For the previews: nothing of this computer.
pub fn sample(page: Page) -> Vec<Row> {
    let row = |glyph, name: &str, note: &str, on| Row { glyph, name: name.into(), note: note.into(), on, id: "0 EN".into(), ..Row::default() };
    match page {
        Page::Wifi => vec![row("\u{E701}", "Home 5G", "Connected", true), row("\u{E701}", "Home", "Saved", false), row("\u{E874}", "Glass Garden", "Secured", false), row("\u{E873}", "Cafe", "Open", false)],
        Page::Blue => vec![row("\u{E7F6}", "Headphones", "Connected", true), row("\u{E7F6}", "Speaker", "Paired", false), row("\u{E702}", "Mouse", "Paired", false)],
        Page::Lang => vec![row("", "English (United States)", "US", true), Row { id: "0 RU".into(), ..row("", "Russian", "Russian", false) }],
        Page::News => vec![row("\u{E7E7}", "Call Alice", "Liquid Widgets · It is time", false), Row { id: "1 EN".into(), ..row("\u{E7E7}", "Backup finished", "Files · 214 files were copied", false) }],
        Page::Tray => unsafe { shell::usual() }.into_iter().take(7).map(|p| Row { name: p.name, tile: p.tile, ..Row::default() }).collect(),
        _ => vec![],
    }
}

#[test]
fn writes_profiles() {
    let p = profile(b"A&B", protection(DOT11_AUTH_ALGO_RSNA_PSK, DOT11_CIPHER_ALGO_CCMP).map(|(a, b)| (a, b, "p<ss&word")));
    assert!(p.contains("<name>A&amp;B</name>") && p.contains("<hex>412642</hex>") && p.contains(">WPA2PSK<") && p.contains(">AES<") && p.contains(">p&lt;ss&amp;word<"));
    assert!(profile(b"x", None).contains("<authentication>open</authentication><encryption>none</encryption>"));
    assert!(protection(DOT11_AUTH_ALGO_RSNA, DOT11_CIPHER_ALGO_CCMP).is_none(), "of a company: not ours");
    assert_eq!(number("17 some.App"), 17);
}
#[test]
fn removed_ones_go_or_say_why() {
    let mut rows: Vec<Row> = ["1 a", "2 b", "3 c"].map(|id| Row { id: id.into(), ..Row::default() }).into();
    settle(&mut rows, |id| match number(id) {
        1 => Some(Duration::from_secs(1)),
        2 => Some(Duration::from_secs(9)),
        _ => None,
    });
    assert_eq!(rows.iter().map(|r| (number(&r.id), r.note.is_empty())).collect::<Vec<_>>(), [(2, false), (3, true)]);
    assert_eq!(opener("Windows.Defender.SecurityCenter", false), "windowsdefender:");
    assert_eq!(opener("A.B!C", true), "shell:AppsFolder\\A.B!C");
    assert_eq!(opener("Windows.SystemToast.X", false), "ms-actioncenter:");
}
/// Reads everything, changes nothing. Names stay out of the output.
#[test]
#[ignore = "reads this computer"]
fn reads_the_lists() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let show = |what: &str, t: Instant, rows: Vec<Row>| {
            let tell = |r: &Row| format!("{}{:?}{}", if r.on { "*" } else { "" }, r.click, if r.tile.is_empty() { "" } else { "+tile" });
            println!("{what}: {} in {} ms, named {}, noted {}: {}", rows.len(), t.elapsed().as_millis(), rows.iter().filter(|r| !r.name.is_empty()).count(), rows.iter().filter(|r| !r.note.is_empty()).count(), rows.iter().map(tell).collect::<Vec<_>>().join(" "));
        };
        let t = Instant::now();
        let mut air = Air::open();
        show("wifi", t, air.rows());
        thread::sleep(Duration::from_secs(5));
        show("wifi after a scan", Instant::now(), air.rows());
        let t = Instant::now();
        show("bluetooth", t, devices().unwrap());
        println!("sound paths {}", speakers().unwrap().len());
        let t = Instant::now();
        let mut tiles = HashMap::new();
        show("tray", t, tray(&mut tiles));
        let t = Instant::now();
        show("tray again", t, tray(&mut tiles));
        let t = Instant::now();
        let l = layouts(GetForegroundWindow());
        println!("{:?}", l.iter().map(|r| (&r.name, &r.note)).collect::<Vec<_>>());
        show("layouts", t, l);
        let t = Instant::now();
        show("news", t, news().unwrap());
    }
}
#[test]
#[ignore = "shows a notification"]
fn removes_notifications() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        use windows::{Data::Xml::Dom::XmlDocument, UI::Notifications::*};
        let ids = |rows: &Vec<Row>| rows.iter().map(|r| r.id.split_once(' ').map_or(0, |a| a.1.len())).collect::<Vec<_>>();
        let all = news().unwrap();
        println!("all {} id lengths {:?}", all.len(), ids(&all));
        // As another program: PowerShell.
        let other = HSTRING::from(r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe");
        let doc = XmlDocument::new().unwrap();
        doc.LoadXml(&HSTRING::from("<toast><visual><binding template='ToastGeneric'><text>Liquid test</text><text>two</text></binding></visual><audio silent='true'/></toast>")).unwrap();
        ToastNotificationManager::CreateToastNotifierWithId(&other).unwrap().Show(&ToastNotification::CreateToastNotification(&doc).unwrap()).unwrap();
        let mine = || news().unwrap().into_iter().filter(|r| r.name == "Liquid test").collect::<Vec<_>>();
        for wait in [1, 7] {
            thread::sleep(Duration::from_secs(wait));
            println!("there {}", mine().len());
        }
        let Some(r) = mine().pop() else { return };
        println!("remove {:?}", UserNotificationListener::Current().unwrap().RemoveNotification(number(&r.id)));
        for _ in 0..3 {
            thread::sleep(Duration::from_millis(500));
            println!("left {}", mine().len());
        }
        println!("history {:?}", ToastNotificationManager::History().unwrap().ClearWithId(&other));
    }
}
