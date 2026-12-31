<h1 align="center">Liquid Widgets</h1>

<p align="center">Liquid glass for Windows 10: widgets, a dock, a start panel and a control center<br>that bend the light of whatever is behind them.</p>

<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a></p>

![Widgets and dock](docs/widgets.png)

One small program written in Rust, with no Electron and no web view. The glass is computed on the CPU: refraction at the edges, a slight colour fringe, rim light and a soft shadow.

> **Beta.** Developed and tested on one laptop: Windows 10 22H2, 1920×1080, 125% scaling. Reports from other setups are welcome.

## What you get

**Widgets.** Clock, weather, now playing, calendar, tasks, a timer, and CPU, memory, disk and battery. They sit on the desktop, snap to each other when dragged, never cover each other, and refract the wallpaper, animated ones included, and the desktop icons.

**Tasks and timer.** Click the tasks and type; a time in the text becomes a reminder: *call Alice 18:30*, *dentist tomorrow 11:00*, *tea in 10 min*, *report friday*, *gift 25.12*, *pills every day 9:00*, *gym every monday 19:00* (24-hour clock). Click a task to change it, right-click it to postpone or delete it; paste a list and every line becomes a task. Click the circle when it is done; a second click within four seconds takes that back, and a repeating one returns at its next time. Reminders and the timer use Windows notifications, so Focus Assist can silence them. One that came due while the program was closed is shown at the next start; a running timer is not kept.

**Dock.** Takes the place of the taskbar. Always visible on a free desktop; slides away when a window needs the space and comes back when you touch the bottom edge of the screen. Stays out of fullscreen games and videos. <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> sends it off the desktop too, <kbd>Win</kbd>+<kbd>Shift</kbd>+<kbd>H</kbd> hides the dock and all widgets to show only the wallpaper; press again to bring them back.

**Music in the dock.** While a player runs, the last tile among the programs is a live sound wave in the colours of the cover. If a player shares no cover, it is taken from the song's own file when Windows Search knows it. Point at it, or at the icon of the program that plays, for the song and its keys. Click it for a player with seeking and the player's own volume, middle-click to pause, turn the wheel for volume. Lyrics that follow the song can be switched on in the settings.

**Start panel.** Opens with <kbd>Win</kbd> or <kbd>Win</kbd>+<kbd>S</kbd>. Just start typing; <kbd>Enter</kbd> runs the first match, or searches your files if no program fits. The original menu is still on <kbd>Ctrl</kbd>+<kbd>Esc</kbd>.

![Start panel](docs/start.png)

**Control center.** Wi‑Fi, Bluetooth, night light, music, volume and brightness. Click the network, volume or battery icon in the dock.

**Lists in the same glass.** The rest of the status strip opens glass panels too: Wi‑Fi networks (with the password for a new one), Bluetooth devices (<kbd>Win</kbd>+<kbd>K</kbd>), hidden tray icons, keyboard languages (<kbd>Win</kbd>+<kbd>Space</kbd>), a calendar and notifications. Swipe a notification aside with the mouse or two fingers on the touchpad to remove it.

**Volume and brightness slider.** Replaces the black Windows box.

![Control center and sliders](docs/control-center.png)

**Glass that adapts.** Over bright pages the dock, panels and sliders turn light and their text turns dark. What moves behind them moves in the glass too.

![Light glass and settings](docs/light-glass.png)

**Small clock.** Optional, always on top, in the corner you choose. Hides over fullscreen video and games.

The interface is in English or Russian, following the Windows display language.

## Install

1. Download the `.exe` from **Releases**, or [build it yourself](#build).
2. Run it. There is no installer and it does not need administrator rights.

The program is not signed, so SmartScreen may warn you about it.

**Settings:** right-click any widget, or press *Customize* in the control center.
**Quit:** right-click any widget → *Quit widgets*. The Windows taskbar comes back.

## What it does to your system

- **Taskbar.** It is hidden and its auto-hide is switched on while the program runs. Both are restored on exit; a small second process does this if the program crashes. If both were killed, start the program and quit it normally. The **^** arrow in the dock lists the tray icons, which are read from Explorer's memory; *Windows taskbar* under them brings up the real one.
- **Keyboard.** A system-wide keyboard hook catches the <kbd>Win</kbd> key, a few combinations with it and the volume keys. Keys are not recorded or sent anywhere. Some antivirus programs may still object to the hook.
- **Screen.** The dock and panels read the windows behind them to draw the glass. The pictures stay in memory.
- **Sound.** While the dock shows playing music, the program measures what the speakers play to draw the wave. Only the height of five bars is kept, and the microphone is never used.
- **Network.** Nothing goes online until you set a weather city or switch lyrics on. Then the city name and its coordinates are sent to [Open‑Meteo](https://open-meteo.com/). Lyrics are off by default; when they are on, opening the player sends the title, artist and length of the song to [LRCLIB](https://lrclib.net/).
- **Autostart.** Only if you turn it on: a task named *Liquid Widgets* in Task Scheduler, because Windows starts the programs of the usual `Run` list late. If the task cannot be made, that list is used.
- **Notifications and Wi‑Fi.** Notifications are read only while their panel is open and are not stored. A Wi‑Fi password goes straight to Windows, which keeps it as usual.
- **Registry.** Night light has no public interface, so the switch edits the Windows record for it, and is hidden if the format is unknown. The first notification adds the program's name under `HKCU\Software\Classes\AppUserModelId\LiquidWidgets`.
- **Files.** `%APPDATA%\LiquidGlass\widgets.txt` for settings, `tasks.txt` next to it for tasks. Tasks never leave the computer.

## Known limits

- The dock works on the main monitor only.
- Brightness works for the built-in display only.
- Only Bluetooth sound devices can be connected from the panel; new devices, wireless displays and company Wi‑Fi open the Windows windows.
- A click on a notification opens its program, not the exact message.
- Microsoft Store apps pinned to the taskbar appear in the dock only while they run.
- The desktop widgets and the small clock do not switch to light glass yet.
- Not tested yet: several monitors, other scaling than 125%, Windows 11.

## Build

You need stable Rust (x64 MSVC), the Visual Studio C++ Build Tools and the Windows SDK.

```powershell
cargo build --release
cargo test
```

The result is `target/release/liquid-widgets.exe`.

The pictures above are drawn by the program itself from sample data:

```powershell
liquid-widgets.exe --preview widgets          # or start, control, settings, music
liquid-widgets.exe --preview settings light   # on a bright background
```

| File | What is in it |
|---|---|
| `lens.rs` | the optics: refraction, light, shadow |
| `sheet.rs` | panels that fade in, glass lying on glass |
| `paint.rs` | text, icons and everything else on the glass |
| `bar.rs`, `start.rs`, `control.rs` | dock, start panel, control center |
| `lists.rs` | networks, Bluetooth, tray icons, languages, notifications |
| `music.rs` | the sound wave and the player |
| `tasks.rs` | tasks, the timer and notifications |
| `shell.rs` | programs, windows and their icons |
| `sources.rs` | what is behind the glass, system load, music, weather |

## License

[MIT](LICENSE). Weather data by [Open‑Meteo.com](https://open-meteo.com/), CC BY 4.0.

Not affiliated with Microsoft or Apple. Program icons in the pictures belong to their owners.
