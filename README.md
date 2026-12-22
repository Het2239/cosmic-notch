# cosmic-notch

A Dynamic Island-style notch for the [COSMIC](https://system76.com/cosmic) desktop (Pop!_OS 24.04), written in Rust with GTK4. It replaces COSMIC's top panel.

**Closed,** it shows the clock and status (battery, network, sound) at the top centre of the screen. Music, timers, recordings and notifications add to it, and a red dot appears while the camera is on (orange for the microphone).

**Open,** on hover or with a shortcut, it has tabs:

| Tab | What it does |
|---|---|
| **Home** | The day at a glance: next event, tasks, mail, music, weather, a market watchlist, reminders, water and notifications |
| **Music** | Any MPRIS player (YouTube Music in a browser works). Big cover or a spinning record, synced lyrics, wave seek bar, shuffle and repeat |
| **Calendar / Mail** | Google Calendar, Tasks and Gmail (needs a Google sign-in, see below) |
| **Focus** | Pomodoro timer (turns on Do Not Disturb) and a quick log |
| **Shelf** | Clipboard history and a file shelf; drop files on the notch; send to your phone over LocalSend |
| **Apps** | App launcher and window switcher |
| **Control** | Brightness, volume, Wi-Fi, Bluetooth, Do Not Disturb, power, a system monitor (GPU included), a camera mirror and the notch's own settings |
| **AI** | Google Gemini, typed or spoken. It can control the computer (volume, apps, windows, calendar…). Voice and accent can be changed |

The default look is macOS-like: its own icon set, the Inter font and smoked glass with real blur. `look = "cosmic"` uses COSMIC's icons and accent instead.

## Install

### From the .deb

```bash
packaging/build-deb.sh                                # builds target/deb/cosmic-notch_<version>_amd64.deb
sudo apt install ./target/deb/cosmic-notch_*_amd64.deb
```

Log out and back in, or run `cosmic-notch-session &`. The notch starts at every login from `/etc/xdg/autostart/cosmic-notch.desktop`.

Only one notch runs at a time: a second launch hands over to the running one. If the notch crashes, it's restarted. If it keeps crashing, COSMIC's panel comes back.

### From source (development)

Install the build tools:

```bash
sudo apt install build-essential pkg-config libgtk-4-dev libssl-dev meson ninja-build
```

gtk4-layer-shell isn't in Pop!_OS 24.04's repos, so build it into `~/.local`:

```bash
git clone https://github.com/wmww/gtk4-layer-shell ~/.local/src/gtk4-layer-shell
cd ~/.local/src/gtk4-layer-shell
meson setup build --prefix ~/.local -Dintrospection=false -Dvapi=false
ninja -C build install
```

Then build and install cosmic-notch, which also sets it to start at login:

```bash
scripts/autostart.sh
```

`scripts/autostart.sh restart | stop | status | uninstall` manage it afterwards.

## Setup

- **AI:** get a free API key at [aistudio.google.com](https://aistudio.google.com/app/apikey) and paste it into the AI tab. It's stored in the system keyring.
- **Calendar, Tasks and Gmail:** you need your own Google Cloud OAuth client.
  1. Create a project at [console.cloud.google.com](https://console.cloud.google.com).
  2. Enable the Calendar, Gmail and Tasks APIs.
  3. Set up the consent screen: External, with you as a test user, or published.
  4. Create an OAuth client ID of type **Desktop app** and download its JSON.
  5. In the Calendar tab, choose **Choose client file…**, or run `cosmic-notch google-login --client client_secret.json`.

  The client and the sign-in are stored in the keyring, never in a file.
- **Phone transfer:** install LocalSend on the phone, on the same network.
- **Music:** nothing to set up. Lyrics come from lrclib.net; turn them off with `[media] lyrics = false`.

## Settings

Settings live in `~/.config/cosmic-notch/config.toml`, written with comments on first run. Changes apply as soon as you save. Common ones are also in **Control → the last page**:

```toml
[notch]
style = "hanging"          # or "floating"
look = "mac"               # or "cosmic"
open_on = "hover"          # or "click"
idle_left = "clock"        # clock, date, weather, markets, cpu, ram, gpu, net, temp, workspaces, status, empty
hide_in_fullscreen = true  # fade out over fullscreen videos and games
tabs = ["home", "music", "calendar", "mail", "focus", "shelf", "apps", "control", "ai"]

[gemini]
voice = "Aoede"            # or pick one in the AI tab's voice settings
accent = "american"        # american, british, indian, australian
```

## Commands and shortcuts

Bind these in COSMIC Settings → Keyboard → Custom shortcuts:

| Command | Does |
|---|---|
| `cosmic-notch toggle` | Open or close the notch |
| `cosmic-notch ai` | Open the AI tab, ready to type |
| `cosmic-notch voice` | Talk to the AI; run again to stop |
| `cosmic-notch clipboard` | Clipboard history (try Super+V) |
| `cosmic-notch apps` | Launcher and window switcher (try Super+Space) |
| `cosmic-notch screenshot` | Take a screenshot |
| `cosmic-notch record` | Start or stop a screen recording |
| `cosmic-notch quit` | Close the notch |
| `cosmic-notch restart` | Restart the notch (also the ↻ button in Control → notch settings) |
| `cosmic-notch restore-panel` | Bring COSMIC's top panel back |

## If something goes wrong

- **No top bar at all:** run `cosmic-notch restore-panel` (from a terminal, or COSMIC's launcher). It works even when the notch doesn't start.
- **Logs:** `~/.local/state/cosmic-notch/notch.log`.
- **Hide it over fullscreen:** this is on by default. Set `hide_in_fullscreen = false` to keep it showing.

## Uninstall

- **The .deb:** `sudo apt remove cosmic-notch`. This closes it and brings COSMIC's panel back.
- **A source install:** `cosmic-notch restore-panel`, then `scripts/autostart.sh stop`, then `scripts/autostart.sh uninstall`.

## Credits and licence

cosmic-notch is GPL-3.0 (it uses `cosmic-protocols`, which is GPL-3.0). It bundles:
- [Phosphor Icons](https://phosphoricons.com) (MIT)
- [Inter](https://rsms.me/inter/) (SIL OFL 1.1)
- in the .deb, [gtk4-layer-shell](https://github.com/wmww/gtk4-layer-shell) (MIT)

The design was inspired by Dynamic Island-style notch apps; no code or assets were taken from them. The design notes are in `plan.md`.
