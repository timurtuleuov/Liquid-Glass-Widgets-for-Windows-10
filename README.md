<h1 align="center">Liquid Widgets</h1>

<p align="center">Liquid glass for Windows 10: widgets, a dock, a start panel and a control center<br>that bend the light of whatever is behind them.</p>

<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a></p>

![Widgets and dock](docs/widgets.png)

One small program written in Rust, with no Electron and no web view. The glass is computed on the CPU: refraction at the edges, a slight colour fringe, rim light and a soft shadow.

> **Beta.** Developed and tested on one laptop: Windows 10 22H2, 1920×1080, 125% scaling. Reports from other setups are welcome.

## What you get

**Widgets.** Clock, weather, now playing, calendar, and CPU, memory, disk and battery. They sit on the desktop, snap to each other when dragged, and refract the wallpaper, animated ones included.

**Dock.** Takes the place of the taskbar. Always visible on a free desktop; slides away when a window needs the space and comes back when you touch the bottom edge of the screen. Stays out of fullscreen games and videos.

**Start panel.** Opens with <kbd>Win</kbd> or <kbd>Win</kbd>+<kbd>S</kbd>. Just start typing; <kbd>Enter</kbd> runs the first match, or searches your files if no program fits. The original menu is still on <kbd>Ctrl</kbd>+<kbd>Esc</kbd>.

![Start panel](docs/start.png)

**Control center.** Wi‑Fi, Bluetooth, night light, music, volume and brightness. Click the network, volume or battery icon in the dock.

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

- **Taskbar.** It is hidden and its auto-hide is switched on while the program runs. Both are restored on exit; a small second process does this if the program crashes. If both were killed, start the program and quit it normally. The **^** arrow in the dock brings up the real taskbar with all tray icons.
- **Keyboard.** A system-wide keyboard hook catches the <kbd>Win</kbd> key and the volume keys. Keys are not recorded or sent anywhere. Some antivirus programs may still object to the hook.
- **Screen.** The dock and panels read the windows behind them to draw the glass. The pictures stay in memory.
- **Network.** Nothing goes online until you set a weather city. Then the city name and its coordinates are sent to [Open‑Meteo](https://open-meteo.com/).
- **Registry.** Autostart adds one entry under `HKCU\…\Run`, only if you turn it on. Night light has no public interface, so the switch edits the Windows record for it, and is hidden if the format is unknown.
- **Settings file.** `%APPDATA%\LiquidGlass\widgets.txt`

## Known limits

- The dock works on the main monitor only.
- Brightness works for the built-in display only.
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
liquid-widgets.exe --preview widgets          # or start, control, settings
liquid-widgets.exe --preview settings light   # on a bright background
```

| File | What is in it |
|---|---|
| `lens.rs` | the optics: refraction, light, shadow |
| `sheet.rs` | panels that fade in, glass lying on glass |
| `paint.rs` | text, icons and everything else on the glass |
| `bar.rs`, `start.rs`, `control.rs` | dock, start panel, control center |
| `shell.rs` | programs, windows and their icons |
| `sources.rs` | what is behind the glass, system load, music, weather |

## License

[MIT](LICENSE). Weather data by [Open‑Meteo.com](https://open-meteo.com/), CC BY 4.0.

Not affiliated with Microsoft or Apple. Program icons in the pictures belong to their owners.
