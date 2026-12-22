English | [繁體中文](README.zh-TW.md)

# MA270U Control

A GUI and command-line tool for adjusting the BenQ MA270U on Linux. The Linux version of the official Display Pilot 2 does not support this monitor.

![Main window and tray panel](docs/screenshot-en.png)

Only the MA270U is supported. Other models may use the same VCP codes for different functions; if you own one and can test on it, please open an issue.

The program talks to the monitor directly over `/dev/i2c-*` (DDC/CI); it needs neither `ddcutil` nor Python.

## Installation

Requires GTK 4.12 or later and libadwaita 1.7 or later (Debian 13, Ubuntu 25.04, Fedora 42 or later). Install the latest release (x86_64):

```bash
curl -fsSL https://raw.githubusercontent.com/single9/ma270u-control/main/install.sh | sh
```

This verifies the download's checksum, installs to `~/.local/bin/ma270u` and adds an entry to the application menu. Run it again to update. You can also download the archive from [Releases](https://github.com/single9/ma270u-control/releases) and run the `install.sh` inside it.

### Building from source

Requires Rust and the development packages. In a clone of this repository, `install.sh` builds the program and installs it to the same place:

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev
./install.sh
```

### Device permissions

If the `ddcutil` package is installed, permissions are already set up. Otherwise, add `--udev` when installing. It uses `sudo` to install `data/60-ma270u-i2c.rules` and to load the `i2c-dev` module now and at every boot:

```bash
curl -fsSL https://raw.githubusercontent.com/single9/ma270u-control/main/install.sh | sh -s -- --udev
```

## Usage

Running without arguments opens the GUI. Command line:

```bash
ma270u get                      # read all settings
ma270u set brightness +5
ma270u set mode coding
ma270u set colorweak red3
ma270u profile save night
ma270u profile apply night
ma270u --help                   # all controls and allowed values
```

With the environment variable `MA270U_DRY_RUN=1` set, values that would be written are only printed, and the monitor is left untouched.

Profiles are stored in `~/.config/ma270u/profiles.json`.

### Language

The GUI, command line and error messages are available in English and Traditional Chinese. By default (`auto`) the language is chosen from `LANGUAGE`, `LC_ALL`, `LC_MESSAGES` and `LANG`, in that order. `zh_TW`, `zh_HK` and `zh_Hant` show Traditional Chinese; every other locale shows English. `LANGUAGE` is a colon-separated preference list, in which whichever of Traditional Chinese or English comes first wins.

To choose a language manually, pick "Interface Language" on the "System" page of the GUI (applied after restarting the app), or use the command line. The setting is stored in `~/.config/ma270u/settings.json`. `--lang` goes before the command, takes priority over the saved setting and only affects that run.

```bash
ma270u lang                      # show the saved setting
ma270u lang zh-TW                # save it: auto, en or zh-TW
ma270u --lang en get             # use English for this command only
LANGUAGE=zh_TW ma270u get        # applies when the saved setting is auto
```

### Automation

`ma270u tray` is a background service: it shows a tray icon and runs the auto-switching rules. Clicking the icon opens a small panel where you can adjust brightness, low blue light and volume, switch color modes and profiles, or pause auto-switching; the scroll wheel adjusts brightness directly, and right-clicking opens a menu. You can turn it on or off on the "Automation" page of the GUI, or set it to start at login.

```bash
ma270u schedule add 22:00 night  # apply "night" every day at 22:00
ma270u windows                   # list the names of open apps
ma270u app add mpv cinema        # switch to Cinema mode while using mpv, switch back afterwards
```

- A scheduled entry is applied only once when its time arrives; you can adjust manually afterwards. With two or more entries, the background service applies the profile for the current period when it starts.
- Per-app switching only works on X11; Wayland does not let programs detect the active window. While an app rule is in effect, scheduled switching is deferred until you leave the app.
- Rules are stored in `~/.config/ma270u/automation.json`; changes take effect immediately.

## Known limitations

- The monitor rejects HDR mode, presumably because it needs an HDR signal.
- The `usbc` input source (`0x15`) is a guess and has not been verified.
- With Brightness Intelligence enabled, the monitor may change the brightness on its own.
- Writing the USB-C configuration (`usbc-config`) has not been tested on hardware; switching it may briefly disconnect USB devices attached to the monitor.
- After changing display scaling you have to wait about 3 seconds, during which the monitor accepts no other settings.
- The MA270U has no PBP or KVM, so neither is offered.
- The frosted glass background needs X11 with a compositor. The main window shows only the blurred desktop background as it was when the window opened, not other windows. Elsewhere, and in high contrast mode, it is not drawn.

## Project structure

| File | Purpose |
|---|---|
| `src/ddc.rs` | DDC/CI packets and monitor discovery |
| `src/controls.rs` | All controls, VCP codes and allowed values; start here to add a control |
| `src/monitor.rs` | Reading and writing the monitor, with verification after writes |
| `src/profiles.rs` | Profile file |
| `src/automation.rs` | Automation rules and switching decisions |
| `src/daemon.rs` | Tray icon and background service |
| `src/panel.rs` | Small tray panel |
| `src/worker.rs` | Background read/write thread used by the UI |
| `src/windows.rs` | Active window detection, panel placement and screen capture (X11) |
| `src/backdrop.rs` | Frosted glass backgrounds |
| `src/widgets.rs`, `src/style.css` | Widgets and styling shared by the GUI and the panel |
| `src/config.rs` | Config files, autostart and single instance |
| `src/cli.rs`, `src/gui.rs` | Command line and GUI |
| `src/i18n.rs` | Locale detection and `.po` parsing |
| `po/zh_TW.po` | Traditional Chinese translations; `po/ma270u.pot` is the template |

Tests: `cargo test` (does not touch the monitor). See `AGENTS.md` for development conventions.

## License

MIT. See [LICENSE](LICENSE).

This is an unofficial project and is not affiliated with or endorsed by BenQ. All trademarks belong to their respective owners.
