# Cosmic Notch: Gemini-powered notch for Pop!_OS COSMIC

Build plan, as of 19 Dec 2026

A notch in the style of the Mac "Dynamic Island" that sits at the top centre of the screen on Pop!_OS COSMIC. It shows whatever media is playing (YouTube Music in the browser, or any other player), Google Calendar and Gmail. It also has an Android-style Gemini assistant that you type to or talk to **inside the notch**, and it answers there in text and out loud. No browser windows are involved.

Since 19 Dec 2026 the aim is wider: a **super controller** for the whole PC. The notch already replaces COSMIC's top bar; phases 8–15 add focus timers, reminders, notifications, clipboard history, a file shelf, phone transfer, weather, finance, Google Drive and more (section 11).

---

## 1. Goals and non-goals

**Goals**
- A native notch that runs on top of COSMIC's Wayland session and expands smoothly on hover or click.
- Media from any MPRIS player (YouTube Music in the browser first, but also Spotify, VLC, mpv, Firefox/Chrome video and so on): title, album art, playback controls, seek bar, and synced lyrics when it's a song.
- Gemini assistant inside the notch:
  - type or talk to it
  - streaming text replies, spoken aloud in a natural voice
  - you can interrupt it mid-sentence, like Gemini Live on Android
  - it can act: play, pause and skip music, read your calendar, summarise mail
- Google Calendar: your next event with a countdown, and today's agenda.
- Gmail: unread count, the latest few senders and subjects, and a click to open them.
- Light on resources: under 100 MB RAM and about 0% CPU when idle. GTK4 with its GPU renderer plus tokio and TLS usually lands around 60–100 MB, so 50 MB isn't realistic.
- Do as much as possible on the RTX GPU, so less is left for the CPU and system RAM (see 3.2).
- Both notch styles, **hanging** (MacBook) and **floating** (Dynamic Island), can be switched in settings.
- English only for now, for text and voice.
- Follows COSMIC's light and dark theme and accent colour.

**Non-goals (for now)**
- Copying Aya Notch's code or assets. We studied its design statically (see `docs/aya-notch-study.md`). Its feature list is a checklist of *what* to build (section 11); every feature is designed and written from scratch for COSMIC, with our own look.
- Scraping gemini.google.com with cookies. It's against Google's terms, puts your account at risk and breaks often.
- Windows or macOS support.
- Being published as a public app. It's for personal use, so Google's app verification isn't needed.

---

## 2. User experience

### 2.1 Notch states

| State | Size (approx.) | Shows | How you get there |
|---|---|---|---|
| **Idle** | 200 × 32 px pill | Nothing, or a tiny dot when something is active | Default |
| **Compact** | 320 × 36 px | Album art, a moving waveform, and the next meeting time on the right | Music playing or a meeting within 15 min |
| **Expanded** | 640 × 220 px | Tabs: Music · Calendar · Mail · Gemini | Hover for 150 ms, or click |
| **Gemini** | 640 × up to 420 px | Chat thread, text box, mic button, voice orb | Click the Gemini icon, or the global shortcut |
| **Peek** | `slim`: one-line pill as wide as its text; `card`: 400 × 64 px with a big icon. Shown for 4 s | A short alert: new mail, meeting starting, track change | An event happens |

- Animations use springs (overshoot, then settle), about 350 ms, so it feels like iOS or Android.
- Moving the mouse away collapses it after 400 ms. Expanded and Gemini take keyboard focus (`OnDemand`), so Esc closes them. Gemini also closes when it loses focus, for example when you click outside.
- Fullscreen apps and games: the notch hides automatically. When a window is **maximised** (not fullscreen), the notch shrinks to a **thin line** at the top edge, and hovering over it brings it back (phase 8, see 4.1).
- **Idle slots:** the left and right of the idle pill can each show `clock`, `date`, `cpu`, `ram` or nothing. A music or timer indicator takes the right slot when active, unless you've filled it.
- **Open trigger:** hover or click (`open_on`). With `remember_tab` on, it reopens on the last tab you used.
- **Look:** `color` = black, `accent-soft` (black with a dim accent glow) or `accent-full` (accent gradient), plus an optional film-grain texture. `fast_animations` shortens transitions, and so does COSMIC's reduced-motion setting.
- **Styles** (setting `notch.style`):
  - `hanging`: flush with the top edge, square top corners, rounded bottom corners. It covers the centre of the COSMIC top panel, so the idle pill shows the **clock** in place of the panel's clock applet. The README explains how to remove the applet from the panel's centre.
  - `floating`: a fully rounded pill placed **below** the panel. It uses exclusive zone 0, so COSMIC places it under the panel by itself (confirmed in phase 0: panel 32 px + 6 px gap → y = 38).
  - Switching style animates live; no restart is needed.

### 2.2 Gemini overlay (Android-style)
- A glowing animated gradient border (Gemini's blue, purple and pink) while it's listening or thinking.
- **Typing:** a text box at the bottom; replies stream in word by word.
- **Voice:** tap the mic, or press the voice shortcut. A second press stops listening, and so does the end of your speech. (COSMIC shortcuts fire on key press only, never on release, so hold-to-talk isn't possible.)
  - A voice "orb" or waveform reacts to your voice, then to Gemini's.
  - Gemini replies out loud, and the text appears as captions at the same time.
  - Talking over Gemini stops it, and it listens again (barge-in).
- Action chips appear when Gemini does something, e.g. "▶ Playing Lo-fi beats" or "📅 3 events today".
- **Quick actions** on the clipboard text: *Summarise*, *Polish*, *Explain*. One click, and the answer streams into the notch.
- The conversation is kept for the session. Optionally, the last N turns are saved locally.

### 2.3 Media tab
- Large album art, title, artist, a seek bar, and buttons for previous, play/pause and next. A button is hidden if the player says it can't do that action (`CanGoNext`, `CanSeek` and so on).
- Synced lyrics scroll with the current line highlighted. They show only when lrclib finds a match, so videos and podcasts simply have none.
- Works with any MPRIS player. YT Music in the browser is the main target. Browsers report MPRIS by default: Chrome/Chromium always, and Firefox through `media.hardwaremediakeys.enabled`, which is on by default.
- With several players open, a player that's playing wins, then the most recent one. You can step through players with a small switcher.
- No "like" button: MPRIS has no such action, and in the browser we can't reach YT Music's own controls.

### 2.4 Calendar tab
- Today's agenda as a vertical timeline, with the current time marked.
- A "Join" button when an event has a Meet link.
- A peek alert 5 minutes before each meeting.

### 2.5 Mail tab
- Unread count and the 5 latest unread messages (sender, subject, time).
- Click one to open it in Gmail in your browser. This is the one action that does open a browser, and only on purpose.
- A "Summarise my inbox" button that sends the messages to Gemini.

### 2.6 Control center (replaces COSMIC's top bar)
Added 18 Dec 2026: the notch takes over everything in COSMIC's top bar, and COSMIC's bar is hidden.

- **No bar:** COSMIC's top bar is removed completely and nothing replaces it as a strip (decided 18 Dec 2026). Everything it did lives in the notch:
  - **Closed notch:** each side shows one of clock, date, CPU, RAM, `workspaces` (dots) or `status` (Do Not Disturb, network, Bluetooth, battery %). Default: clock left, status right.
  - **Control tab header:** workspace dots (click to switch, scroll to cycle, click the current one for the overview).
  - **Control tab, page 2:** auto-tiling for the current workspace, keyboard layout, app library, workspaces overview, Settings.
- **Control tab** (in the notch):
  - Tiles: Wi-Fi, Bluetooth, Do Not Disturb, power profile (battery saver / balanced / performance), auto-tiling. A tile's arrow opens its list: Wi-Fi networks (connect to saved or open ones; a password field for new ones), Bluetooth devices (connect or disconnect).
  - Sliders: volume (with mute and output device), screen brightness, keyboard backlight when there is one.
  - Battery line: "78 % · 2 h 10 min left" or "Charging · full in 40 min".
  - Keyboard layout switch, when there's more than one.
  - Power row: lock, log out, suspend, restart, shut down. Log out, restart and shut down ask "tap again to confirm".
- **Tray icons:** background apps (Discord, Steam …) as tiles on the Control tab's "Apps" page. The icon activates the app; the name opens its menu inside the notch.
- **Not carried over:** the notification history list. COSMIC keeps it inside its panel applet, so it goes away with the bar. Notifications still pop up as usual, and Do Not Disturb works.
- **Hiding COSMIC's bar:** the notch hides COSMIC's panel (saving the old setting) and can put it back. COSMIC Settings → Desktop → Panel can also turn it back on.

---

## 3. Architecture

```
┌──────────────────────────── cosmic-notch (one Rust process) ────────────────────────────┐
│                                                                                          │
│  UI layer (GTK4 + gtk4-layer-shell)                                                      │
│   ├─ NotchWindow (layer surface, top-centre, overlay layer)                              │
│   ├─ Views: Idle · Compact · Expanded{Music,Calendar,Mail} · Gemini · Peek               │
│   └─ Theme: reads COSMIC theme → CSS variables                                           │
│                    ▲  state updates (channels)            │ user actions                 │
│                    │                                      ▼                              │
│  Core (tokio async runtime) ── AppState store (single source of truth)                   │
│   ├─ media::     MPRIS watcher via zbus  ──► D-Bus session bus ◄── any player / browser │
│   ├─ lyrics::    lrclib.net client + cache                                               │
│   ├─ gemini::text   Gemini API (streaming generateContent, function calling)            │
│   ├─ gemini::live   Gemini Live API (WebSocket, audio in/out, barge-in, tools)           │
│   ├─ audio::     PipeWire mic capture (16 kHz) + playback (24 kHz)                       │
│   ├─ google::auth   OAuth 2.0 desktop flow (loopback + PKCE), tokens in keyring          │
│   ├─ google::calendar  Calendar API v3 polling                                           │
│   ├─ google::gmail     Gmail API v1 polling                                              │
│   ├─ tools::     the functions Gemini can call (music, calendar, gmail, system)          │
│   ├─ ipc::       D-Bus service org.cosmicnotch.Control (toggle, gemini, show)            │
│   └─ wl_watch::  2nd Wayland connection: cosmic-toplevel-info (fullscreen detection)     │
│                                                                                          │
└──────────────────────────────────────────────────────────────────────────────────────────┘
        ▲
        │ `cosmic-notch toggle-gemini` (small CLI) ← COSMIC custom keyboard shortcut
```

### 3.1 Tech stack

| Area | Choice | Why |
|---|---|---|
| Language | **Rust** (stable) | Same language as COSMIC; fast, low memory |
| UI toolkit | **GTK4** (`gtk4` crate) + CSS | Mature; good animation and CSS theming |
| Overlay | **gtk4-layer-shell** | Wayland layer-shell, the protocol COSMIC uses for panels and notifications |
| Async | **tokio** | Network, WebSockets and timers |
| D-Bus | **zbus** | MPRIS, our own control service, notifications |
| HTTP | **reqwest** (rustls) | Gemini REST, Google APIs, lrclib |
| WebSocket | **tokio-tungstenite** | Gemini Live API |
| Audio | **cpal** (or the **pipewire** crate as a fallback) | Mic capture and playback; cpal reaches PipeWire through its ALSA layer and is much simpler |
| OAuth | **oauth2** crate | Google sign-in with PKCE and a loopback redirect |
| Secrets | **keyring** crate (Secret Service) | API key and refresh token stored in GNOME Keyring or KWallet, never in plain text |
| Config | **serde** + TOML in `~/.config/cosmic-notch/config.toml` | Easy to edit |
| Images | **image** crate + GdkTexture | Album art |
| Logging | **tracing** | Debugging |

### 3.2 GPU use (RTX 3050 Ti)

This laptop runs in `system76-power` **nvidia** graphics mode, so the COSMIC compositor and every GTK4 app already draw on the RTX. What we can and can't do:

- **Moves to the GPU:** all drawing. Pop!_OS 24.04 ships GTK 4.14, where the default renderer is `ngl` (OpenGL), and that already runs on the RTX. Vulkan (`GSK_RENDERER=vulkan`) is experimental in 4.14; we'll measure both in phase 1 and keep the faster one. It handles the pill shape, spring animations, blur, the Gemini gradient glow and the voice orb. Album art and glyph caches are kept as GPU textures (`GdkTexture`). We drop the CPU copy of each image as soon as it's uploaded.
- **Stays on the CPU:** the program's own memory (state, network buffers, JSON, tokio), the GTK object tree, and decoding audio and images. A process's heap can't live in VRAM. Gemini itself runs on Google's servers, so there's no model on the GPU.
- **Optional later:** an offline wake word or local speech-to-text (for example whisper.cpp with CUDA) would use the GPU properly. That's tied to the wake-word stretch goal.
- If you ever switch to `hybrid` mode, rendering moves to the Intel GPU. Forcing the notch onto the RTX there would keep the dGPU awake and cost battery, so we won't.

> Why not libcosmic? It's COSMIC's native toolkit, but its layer-shell and fine-grained animation support is less mature for a custom shape like this. GTK4 + layer-shell is the proven route (projects like Dynisland use it). We copy COSMIC's colours so it still looks native. This can be revisited later.

---

## 4. Module specs

### 4.1 Notch window (`ui::notch`)
- Layer: `Overlay`. Anchor: `Top` only, so it sits horizontally centred. Exclusive zone: `0`, so it doesn't push windows down.
- Position comes from `notch.style`. `hanging`: exclusive zone -1 (ignores the panel), margin 0, over the panel's centre. `floating`: exclusive zone 0 (the compositor keeps it clear of the panel), margin = `floating_gap`.
- **One fixed-size transparent surface** at the largest size (about 660 × 440 px). The pill is drawn inside it and animated; the surface itself never resizes. Resizing a layer surface every frame needs a compositor round trip each time and causes jank, so we avoid it.
- **Input region:** only the visible pill shape receives clicks, so clicks around it reach the windows underneath. The region is updated on every animation frame (cheap: one rectangle).
- **Keyboard:** `KeyboardMode::None` when Idle or Compact; `OnDemand` when Expanded or in Gemini, so Esc and typing work.
- Width, height and corner radius are animated with a spring function, driven by the GTK frame clock (it follows the monitor's refresh rate).
- **Multi-monitor:** Wayland has no "primary" monitor. The config names a connector (for example `eDP-1`); if it's missing, the notch uses the monitor where the pointer is.
- **Fullscreen hide:** layer-shell apps aren't told when a window goes fullscreen. `wl_watch` opens a second Wayland connection, binds COSMIC's `zcosmic_toplevel_info_v1`, and hides the notch while a fullscreen window is active on its monitor.

### 4.2 Media (`media`)
- Watch the D-Bus session bus for names matching `org.mpris.MediaPlayer2.*`.
- Pick the active player: one that's playing wins, then the most recently changed one. Browser players are named `org.mpris.MediaPlayer2.chromium.instance…` or `firefox.instance…`.
- Read `Metadata` (title, artist, album, artUrl, length), `PlaybackStatus` and the `Can*` flags. Listen for `PropertiesChanged`.
- `Position` never sends change events. Read it once, run a local clock from there, and resync on the `Seeked` signal and on play/pause.
- Commands: `PlayPause`, `Next`, `Previous`, `SetPosition`. Volume goes through `wpctl`, since browsers ignore the MPRIS `Volume` property.
- Album art: load `artUrl` (http, or file such as Chrome's `/tmp/.org.chromium.Chromium.*`), cache it in `~/.cache/cosmic-notch/art/`, and extract the dominant colour to tint the expanded view. Some players send no art; show a generic icon then.
- Waveform in compact mode: a simple animated bar pattern while playing. Real audio levels from PipeWire are a stretch goal.

### 4.3 Lyrics (`lyrics`)
- `GET https://lrclib.net/api/get?track_name=…&artist_name=…&album_name=…&duration=…`
- Parse `syncedLyrics` (LRC format, `[mm:ss.xx] line`). Fall back to `plainLyrics`.
- Cache by `artist|title` on disk.
- Highlight the current line from the MPRIS position, interpolated locally between updates, plus a user offset (`lyrics_offset_ms`) for late or early lyrics.
- The settings say plainly that title, artist and length are sent to lrclib.net when lyrics are on.

### 4.4 Gemini text chat (`gemini::text`)
- REST `streamGenerateContent` (server-sent events) with your API key from the keyring. The key is read and written through the Secret Service D-Bus API directly with zbus 6 (no extra keyring crate, which would pull in a second zbus).
- On a rate limit (429), retry once with `fallback_model` and say so in the notch; a rejected key (400 `API_KEY_INVALID`, 401, 403) returns to the key page.
- A system prompt describes the assistant's role and the available tools, plus the current context: song playing, current time and next event.
- The **function calling** loop:
  1. The model returns a `functionCall`.
  2. Run the tool.
  3. Send back a `functionResponse`.
  4. The model continues its answer.
- Render markdown-lite: bold, lists and code in a monospace block.
- The model name is configurable. The default is Google's alias `gemini-flash-lite-latest`, which always points at the current Flash-Lite model, so renames don't break us (an idea from Aya Notch). Measured 18 Dec 2026: Flash-Lite answers in 1.5–4 s, while `gemini-flash-latest` often answered 503 "high demand" only after 15–45 s, so it's opt-in. `gemini-3.1-flash-lite` is the fallback, used on 429, on 500/503/504, or when nothing arrives within 12 s; a stream silent for 30 s stops with an error.

### 4.5 Gemini voice (`gemini::live` + `audio`)
- Connect to the **Gemini Live API** over WebSocket, using a native-audio Live model (check AI Studio for the current name). Language is fixed to English (`en-US`) in the speech config.
- Live sessions have time limits (about 10–15 min per connection). Use session resumption and the server's `goAway` warning to reconnect without losing the conversation.
- The setup message carries:
  - the model
  - system instructions
  - tools (the same function declarations as text chat)
  - voice name
  - audio output on, with output transcription so captions can show
- **Mic:** capture via cpal, 16 kHz mono 16-bit PCM, sent in roughly 20–40 ms chunks as realtime input.
- **Speaker:** the reply arrives as 24 kHz 16-bit PCM chunks. Play them through a small jitter buffer.
- **Barge-in:** the server's voice-activity detection notices you speaking and sends an `interrupted` signal. Stop playback immediately and flush the buffer.
- **Echo:** without headphones, Gemini can hear itself. Recommend enabling PipeWire's echo-cancel module. As a fallback, a manual mode turns the mic off while Gemini speaks, and you tap to talk again.
- Tool calls work the same as in text chat, via `toolCall` and `toolResponse` messages.
- Close the session after 60 s of silence to save quota.
- **Built (Phase 4, 18 Dec 2026):**
  - Measured with the user's key (time to session ready / first audio after a question): `gemini-4-live` 1.5 s / 0.5 s, `gemini-3.8-live` 1.3 s / 0.7 s, `gemini-3.1-flash-live-preview` 1.1 s / 0.8 s, `gemini-2.5-flash-native-audio-latest` 1.1 s / 2.8 s. Default `live_model = "gemini-4-live"`, voice `Aoede` (female, chosen by the user; Kore, Leda and Zephyr also checked).
  - Audio through cpal 0.18 on its ALSA host (PipeWire's ALSA plugin), so no extra system libraries. We ask for 16 kHz mono in and 24 kHz mono out, and resample ourselves if the device refuses. Devices open in ~35 ms.
  - `mic_mode = auto | full | half` replaces `manual_mic`. `auto` is full duplex (talk over it to interrupt) when the output is headphones or Bluetooth, or the mic is PipeWire's echo-cancel source (asked via `pactl`); otherwise half duplex: the mic is off while the AI speaks, plus 450 ms, and tapping the orb cuts the answer.
  - Spoken turns land in the chat as messages (from the live transcripts), so typing and talking share one history; the last 6 turns go into the voice session's system prompt.
  - `cosmic-notch voice` starts talking; a second press ends it. The notch glow turns while a voice session runs, even when closed.

### 4.6 Tools Gemini can call (`tools`)

| Function | What it does | Needs |
|---|---|---|
| `media_control(action)` | play, pause, next, previous, seek | MPRIS |
| `media_now_playing()` | Current track and player info | MPRIS |
| `music_search(query)` | Opens `music.youtube.com/search?q=…` in the browser. You press play yourself, since a browser tab can't be told to | xdg-open |
| `set_volume(percent)` | System volume | `system::audio` |
| `set_toggle(wifi\|bluetooth\|dnd, on)` | Quick settings | `system` (phase 5) |
| `set_brightness(percent)` | Screen brightness | `system::power` |
| `calendar_list(range)` | Events today, tomorrow or this week | Calendar API |
| `calendar_create(title, start, end)` | Adds an event, after you confirm in the notch | Calendar API, write scope |
| `gmail_unread(limit)` | Latest unread messages | Gmail API |
| `gmail_read(id)` | Full text of one message, for summarising | Gmail API |
| `open_url(url)` | Opens a link in your browser | xdg-open |
| `timer_start(minutes, label)` | Countdown shown in the notch | Local |

Rule: anything that **creates, sends or deletes** shows a confirm chip in the notch first. Gemini never sends email in v1.

- **Built (phase 6, 18 Dec 2026):** `tools` holds the functions for text and voice alike: `now_playing`, `system_status`, `media_control` (play, pause, toggle, next, previous, restart, seek), `music_search`, `set_volume` (percent and/or muted), `set_brightness`, `set_toggle` (wifi, bluetooth, do_not_disturb, airplane_mode), `set_power_mode`, `switch_workspace`, `set_auto_tiling`, `open_url` (http/https only), `lock_screen`. Commands go out on the notch's own channels; answers about state come from a snapshot the notch updates. Text: up to 5 rounds per answer, the model's parts echoed back verbatim (thought signatures), and no fallback-model retry once something ran (it would run twice). Voice: `toolCall` → `toolResponse` inside the Live session. The chat shows a small "⚙ Set volume to 30%" note per call. None of these create, send or delete, so no confirm chips yet; `timer_start` moves to phase 8 with its countdown view.
- Measured 18 Dec 2026: text "set the volume to 30" answered in 3.5 s (two requests); voice called `set_volume` 0.7–1.0 s after the question and spoke the confirmation by 3.5 s.

### 4.7 Google sign-in (`google::auth`)
- Desktop OAuth flow:
  1. Open the Google consent page in your browser, once only.
  2. Google redirects to `http://127.0.0.1:<random port>/callback` with a PKCE code.
  3. Exchange the code for tokens.
- Scopes:
  - `calendar.readonly` (add `calendar.events` when creating events)
  - `gmail.readonly`
- The refresh token goes into the keyring, and access tokens refresh automatically.
- Account: a **personal Gmail**. In Testing mode, refresh tokens expire after 7 days, which would mean signing in again every week. So the plan is:
  1. Set the consent screen to **In production** without verification. On first sign-in Google shows an "unverified app" warning; click *Advanced → Go to cosmic-notch*. Unverified apps are limited to 100 users, which doesn't matter for one person. The 7-day limit applies only to Testing mode, so the token should last; we confirm this in phase 7.
  2. If Google refuses that for the restricted `gmail.readonly` scope, fall back to Testing mode with a test user, plus the "Sign in again" chip.
- Either way, the notch detects an `invalid_grant` error and shows a "Sign in again" chip.

### 4.8 Calendar (`google::calendar`)
- Poll `events.list` on the primary calendar every 5 min, from now to the end of tomorrow, with `singleEvents=true` and `orderBy=startTime`.
- Compute the "next event" and its countdown locally every 30 s.
- Show a peek 5 min before an event starts. Read the Meet link from `hangoutLink` or `conferenceData`.

### 4.9 Gmail (`google::gmail`)
- Poll `users.messages.list?q=is:unread in:inbox&maxResults=5` every 2 min, then `messages.get` with `format=metadata` for From, Subject and Date.
- Use `historyId` to check cheaply for changes. Show a peek on new unread mail, which you can mute.

### 4.10 Theme (`ui::theme`)
- Read COSMIC's theme settings (dark/light mode and accent colour) from its config files and watch them for changes (inotify). Mode is in `com.system76.CosmicTheme.Mode/v1/is_dark`; colours are RON files in `com.system76.CosmicTheme.{Dark,Light}/v1/`. We parse them with the `ron` crate rather than pull in libcosmic.
- Map them to GTK CSS variables:
  - the pill is always near-black, for the notch look
  - accent colour is used for highlights
  - text uses COSMIC's foreground colour

### 4.11 Control service and shortcut (`ipc`)
- Wayland doesn't let apps grab global hotkeys themselves. Instead, a second run of the same binary passes its command to the running notch. GApplication does this over D-Bus (`HANDLES_COMMAND_LINE`), so no separate service is needed (built in phase 3):
  - `cosmic-notch toggle` · `cosmic-notch ai` (alias `gemini`) · `cosmic-notch voice` (phase 4)
- Opened by the shortcut, the notch grabs the keyboard briefly (`Exclusive`), then switches to `OnDemand`, so you can type at once and a click elsewhere still takes focus away and closes Gemini.
- In **COSMIC Settings → Keyboard → Custom shortcuts**, bind:
  - `Super+G` → `cosmic-notch gemini`
  - `Super+Shift+G` → `cosmic-notch gemini --voice` (press to start; press again to stop)

---

### 4.12 Control center (`ui::views::{control, status}`, `system`)
Each part talks to the same service COSMIC's own applet uses (checked on this machine 18 Dec 2026):

| Part | Backend |
|---|---|
| Volume, output device | PipeWire through `pactl -f json` (state) and `pactl subscribe` (changes); set with `pactl set-sink-*` |
| Network, Wi-Fi | NetworkManager on the system bus (state, Wi-Fi on/off, access points, activate a connection) |
| Bluetooth | BlueZ on the system bus (adapter power, paired devices, connect/disconnect) |
| Battery | UPower `DisplayDevice` (percentage, state, time left) |
| Power profile | `org.freedesktop.UPower.PowerProfiles` (system76-power provides it on Pop!_OS) |
| Brightness, keyboard backlight | `com.system76.CosmicSettingsDaemon` properties `DisplayBrightness` / `MaxDisplayBrightness` / `KeyboardBrightness` |
| Do Not Disturb | COSMIC config `com.system76.CosmicNotifications/v1/do_not_disturb` |
| Lock, log out, suspend, restart, shut down | `loginctl lock-session`; `com.system76.CosmicSession` `Exit`; logind `Suspend` / `Reboot` / `PowerOff` |
| Workspaces | Wayland `ext-workspace-v1` on a 2nd Wayland connection (cosmic-comp supports it; also `zcosmic_workspace_manager_v2`) |
| Auto-tiling | COSMIC config `com.system76.CosmicComp/v1/autotile` |
| Keyboard layout | COSMIC config `com.system76.CosmicComp/v1/xkb_config` (layouts in order; the first is active) |
| App library | runs `cosmic-app-library` |
| Tray | StatusNotifierHost: registers with `org.kde.StatusNotifierWatcher` (run by `cosmic-applet-status-area --status-notifier-watcher` as a systemd user service, so it survives hiding the panel); item icons and `com.canonical.dbusmenu` menus as a GTK popover |
| Hide COSMIC's bar | COSMIC config `com.system76.CosmicPanel/v1/entries`: `["Panel"]` → `[]`, old value backed up in `~/.local/state/cosmic-notch/` |

- **Built (5a, 18 Dec 2026):** `system::{sound, network, bluetooth, power}` backends, each re-reading its service on any signal under its object path (debounced 120 ms) and sending its whole state; commands run as separate tasks. Control tab (Music · Control · ✦ AI): Wi-Fi, Bluetooth, Do Not Disturb and power profile tiles; lists for Wi-Fi networks (saved or open connect at once, secured new ones ask for a password inline), Bluetooth devices and sound outputs; volume and brightness sliders (incoming values ignored for 0.9 s after you move one); battery line; power buttons with "tap again" for log out, restart and shut down. A read-only live test (`cargo test -- --ignored`) checks every backend against the real services.
- Auto-tiling is per workspace on this machine (`autotile_behavior: PerWorkspace`), so its toggle needs the workspace protocol and moves to 5b.
- **Built (5b, 18 Dec 2026):** `system::workspaces` keeps its own Wayland connection on a thread (`ext-workspace-v1`, plus `zcosmic_workspace_handle_v2` for per-workspace tiling) and sends a snapshot per change; the notch shows its monitor's group. `system::keyboard` rotates the layouts in `xkb_config`; `system::dnd` reads and writes Do Not Disturb. `ui::views::status` has the workspace dots and status icons, used by the closed notch (`workspaces` / `status` slots) and the Control tab (header dots; page 2 auto-tiling and keyboard tiles; app library, overview and Settings buttons). A first try with a separate bar surface was dropped: the notch is the only UI.
- **Built (5c, 18 Dec 2026):** `system::tray` is a StatusNotifierHost: it owns `org.kde.StatusNotifierHost-<pid>-1`, registers with the watcher (re-registering if the watcher restarts), reads each item with `GetAll` (title, status, icon name, file path or ARGB pixmap, tooltip, menu) and re-reads an item when it signals a change. Menus come from `com.canonical.dbusmenu` (`AboutToShow`, `GetLayout`, `Event "clicked"`) and refresh while open. Control tab page 3 "Apps" shows a tile per app (icon activates, name opens the menu; middle click is the secondary action; Ayatana items open the menu either way). The menu opens inside the notch with submenus and check marks, not as a popup, because a popup would count as leaving the notch and close it. Passive items are hidden.
- **Built (5d, 18 Dec 2026):** `system::panel` takes "Panel" out of COSMIC's panel list (other panels such as the dock stay), saving the old list in `~/.local/state/cosmic-notch/cosmic-panel-entries`; COSMIC removes the panel live. `[desktop] hide_cosmic_panel = false` restores it (only if the notch hid it), and `cosmic-notch restore-panel` works without a running notch. `[desktop] reserve_top` adds an invisible full-width Bottom-layer surface whose exclusive zone keeps windows below the closed notch (idle height; plus both gaps in floating style). Without COSMIC's panel the floating pill measures its gap from the top edge.
- Control tab page 4 "Notch" switches the notch's own settings by rewriting single lines of `config.toml` (comments kept; the file watcher applies them): COSMIC's top bar hidden or shown, windows below the notch or full screen, hanging or floating, open on hover or click, lyrics; "All settings" opens the file.
- COSMIC's watcher (`com.system76.CosmicStatusNotifierWatcher`, D-Bus activatable) quits when COSMIC's panel goes away, so the tray host starts it with `StartServiceByName` whenever it's missing; apps re-register by themselves.
- Licence note: the workspace/tiling protocol comes from the `cosmic-protocols` crate (GPL-3.0), so a packaged build (phase 8) is GPL-3.0.

## 5. Roadmap

Each phase ends with something that works on your machine.

| Phase | What gets built | Done when |
|---|---|---|
| **0. Spike** (½ day) | Minimal GTK4 + layer-shell window on COSMIC | A black pill appears top-centre, stays above windows, and clicks pass through around it |
| **1. Notch shell** (2–3 days) | Fixed surface with the pill drawn inside, states, spring animations, hover and click, input region, hanging and floating styles, theme, config file | Hover expands smoothly to an empty tab view; Esc collapses it; no flicker; switching style in the config animates live |
| **2. Media** (2–3 days) | MPRIS watcher, player switching, compact and expanded media views, album art, seek, lyrics | YT Music in the browser shows art, lyrics follow the song, buttons work; a YouTube video or VLC also shows up |
| **3. Gemini text** (2–3 days) | API key setup, chat view, streaming, markdown-lite, history | Typing a question gets a streamed answer inside the notch |
| **4. Gemini voice** (4–5 days) | cpal audio, Live API WebSocket, session resumption, voice orb, captions, barge-in, manual-mic fallback | You speak, Gemini answers out loud within about 1 s; talking over it interrupts it |
| **5a. Control center: quick settings** (2–3 days) | `system` backends (audio, network, Bluetooth, battery, power profile, brightness, DND, power actions), Control tab | Everything the right side of COSMIC's bar does day to day works from the notch |
| **5b. Workspaces, tiling, layout, status** (2 days) | Workspace dots (`ext-workspace-v1`) and status icons in the closed notch; workspaces, auto-tiling, keyboard layout and app library in the Control tab | Switching workspaces, tiling and layout works from the notch |
| **5c. Tray** (2 days) | StatusNotifierHost, app tiles in the Control tab, dbusmenu menus inside the notch | Discord/Steam tray icons show and their menus work |
| **5d. Remove COSMIC's bar** (½ day) | Hide/restore COSMIC's panel with backup, polish | COSMIC's bar is gone and nothing is missing |
| **6. AI actions** (1–2 days) | Function calling in text and voice, reusing the `system` and media backends; confirm chips | "Skip this song", "volume to 30", "turn off Bluetooth" work by voice and text |
| **7. Google** (3–4 days) | OAuth, keyring, Calendar and Mail tabs, peeks, calendar and Gmail tools | Next meeting shows with a countdown; "any important mail?" gets a spoken summary |
| **8. Notifications and reminders** (3 days) | One-line notifications, reminders, water on one scheduler + peek engine (11.1) | A Discord message shows as a one-line peek; "remind me in 20 minutes to stretch" peeks on time |
| **9. Focus and quick log** (2 days) | Pomodoro timer in the closed notch with auto-DND; quick log notes (11.2) | A 25-minute focus runs in the closed notch with DND on, then a break peek |
| **10. Clipboard and shelf** (3 days) | Clipboard history; file shelf with drag in and out (11.3) | Copy three things, paste the first again from the notch; drop a file on the notch and drag it into an email later |
| **11. Phone transfer** (3 days) | Send and receive files and text with the phone (11.4) | A photo from the phone lands in Downloads with a peek; a file from the shelf reaches the phone |
| **12. Home, weather and finance** (3 days) | Home overview tab, weather, watchlist, configurable tabs (11.5) | The Home tab shows the day at a glance; the closed notch can show the temperature or a ticker |
| **13. Google Drive** (2 days) | Recent files, search, upload from the shelf, AI search (11.6) | "Find my resume on Drive" opens it; a shelf file uploads with one click |
| **14. Super controller** (4–5 days) | App launcher, window switcher, screenshots, system monitor (GPU included), more AI tools (11.7) | Apps, windows, screenshots and system stats are all a hover away, by mouse or voice |
| **15. Looks** (2 days) | Retro cassette and vinyl music styles, slim/card peeks, tab order (11.8) | The Music tab can be a spinning cassette driven by the real playback |
| **16. Polish and ship** (2–3 days) ✅ | Settings panel (style, monitor and so on), fullscreen hide via `wl_watch`, autostart, `.deb` package, error states, limit handling, docs | Installs with `sudo apt install ./cosmic-notch.deb` and starts at login |

Rough total: **4–5 weeks** of evenings for phases 0–7, about **4 more** for 8–16. With me writing the code, mostly testing time on your side.

---

## 6. Project layout

```
cosmic-notch/
├─ Cargo.toml
├─ README.md
├─ assets/
│  ├─ style.css              # notch look, animations, gradient glow
│  └─ icons/
├─ src/
│  ├─ main.rs                # starts tokio + GTK, wires channels
│  ├─ cli.rs                 # `cosmic-notch toggle|gemini` → D-Bus
│  ├─ config.rs              # TOML load/save
│  ├─ state.rs               # AppState + events
│  ├─ ui/
│  │  ├─ notch.rs            # layer-shell window, sizing, input region
│  │  ├─ anim.rs             # spring animation helper
│  │  ├─ theme.rs            # COSMIC theme → CSS
│  │  └─ views/{idle,compact,music,calendar,mail,gemini,peek}.rs
│  ├─ media/{mpris.rs,art.rs,clock.rs}
│  ├─ lyrics.rs
│  ├─ gemini/{text.rs,live.rs,tools.rs,prompt.rs}
│  ├─ audio/{capture.rs,playback.rs}
│  ├─ google/{auth.rs,calendar.rs,gmail.rs}
│  ├─ ipc.rs
│  └─ wl_watch.rs            # cosmic-toplevel-info → fullscreen state
└─ packaging/
   ├─ cosmic-notch.desktop    # autostart entry
   └─ debian/
```

### 6.1 Config file (`~/.config/cosmic-notch/config.toml`)

```toml
[notch]
monitor = "eDP-1"          # connector name; empty = monitor under the pointer
style = "hanging"          # "hanging" (over the panel, shows the clock) or "floating" (below the panel)
floating_gap = 6           # px between the panel and the floating pill
idle_height = 36           # 28–48
compact_narrow = false
idle_left = "clock"        # clock | date | cpu | ram | empty
idle_right = "empty"       # music/timer indicators show here when empty
open_on = "hover"          # or "click"
hover_delay_ms = 150
remember_tab = true
fast_animations = false
color = "black"            # black | accent-soft | accent-full
grain = false
peek_style = "slim"        # or "card"
hide_in_fullscreen = true
thin_when_maximized = true

[media]
preferred_player = ""      # optional, e.g. "chromium" or "firefox"; empty = whatever is playing
lyrics = true
lyrics_offset_ms = 0

[gemini]
model = "gemini-flash-lite-latest"
fallback_model = "gemini-3.1-flash-lite"
live_model = "gemini-4-live"
voice = "Aoede"
mic_mode = "auto"          # auto | full | half (mic off while the AI speaks)
save_history = false

[google]
calendar_poll_min = 5
gmail_poll_min = 2
mail_peeks = true
```

API keys and tokens are **not** in this file. They live in the system keyring.

---

## 7. Setup on your side

### 7.1 Pop!_OS packages
```bash
sudo apt install build-essential pkg-config libgtk-4-dev libgtk4-layer-shell-dev \
                 libpipewire-0.3-dev libclang-dev libssl-dev
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```
(`libgtk4-layer-shell-dev` isn't in the Pop!_OS 24.04 repos (checked 18 Dec 2026), so we build gtk4-layer-shell from source with meson into `~/.local`, with introspection and Vala off, so no extra packages are needed. `libclang-dev` and `libpipewire-0.3-dev` are only needed if we switch from cpal to the pipewire crate.)

### 7.2 Gemini API key
1. Go to **aistudio.google.com** → *Get API key* → create a key.
2. On first launch the notch asks for the key and saves it to the keyring.
3. Check your free-tier limits on the same page.

### 7.3 Google Calendar and Gmail (phase 7)
1. Go to **console.cloud.google.com**, create a project and name it "cosmic-notch".
2. Enable **Google Calendar API**, **Gmail API** and **Google Tasks API** (APIs & Services → Library).
3. Set up the OAuth consent screen (Google Auth Platform): External, add your Gmail as a test user, and add the scopes `calendar.events`, `calendar.calendarlist.readonly`, `tasks` and `gmail.readonly`.
   - **In production** (Audience → Publish app) is best: Google warns once that the app is unverified (*Advanced → Go to cosmic-notch*), and the sign-in lasts.
   - **Testing** also works, but Google ends the sign-in after 7 days; the notch then shows "Sign in again".
4. Create credentials: OAuth client ID → **Desktop app**, then download the JSON.
5. Open the notch's **Calendar** tab → **Choose client file…** and pick the JSON (or run `cosmic-notch google-login --client ./client_secret.json`). The browser opens once; approve it and you're done.

The client and the sign-in are stored in the system keyring, never in the config. `cosmic-notch google-logout` (or the sign-out button in the Calendar tab, clicked twice) forgets the sign-in.

As built: the Calendar tab lists today (finished events greyed) and tomorrow from every calendar ticked in Google Calendar, plus open Google Tasks (overdue, today, tomorrow, undated; tick one to mark it done), with a Join button from 15 minutes before a video call; the Mail tab lists the newest unread mail and opens threads in Gmail, and **✦ Summarise** asks the AI. The closed notch peeks before meetings and on new mail (`[google]` settings). The AI can list and add events (adding waits for an *Add* click in the AI tab) and read unread mail; email text is passed to it as data, with an instruction never to act on what an email says.

### 7.4 Media
Play YouTube Music (or anything else) in Chrome, Chromium or Firefox, or in any MPRIS player. Nothing else is needed.

### 7.4b Panel clock (hanging style only)
The hanging notch covers the panel's centre clock and shows the time itself. To avoid two clocks, remove "Date, time and calendar" from the panel's centre in COSMIC Settings → Desktop → Panel → Configure applets. Once COSMIC's bar is removed (phase 5d), this no longer matters.

### 7.5 Optional: echo cancellation for voice without headphones
Enable PipeWire's `echo-cancel` module and select the echo-cancelled mic as default. The README will include a ready-made config snippet.

---

## 8. Risks and how we handle them

| Risk | Impact | Plan |
|---|---|---|
| COSMIC layer-shell quirks (input region, overlay above fullscreen) | Notch blocks clicks or hides wrongly | Phase 0 spike checks this first; fallback is a smaller always-on input area |
| Gemini free-tier limits | Replies stop for a while | Show "limit reached, retry in X" in the notch; configurable cheaper model; close voice sessions when idle |
| Live API model or protocol changes | Voice breaks after an update | Model name in config; keep the protocol code in one file; text chat still works |
| Echo during voice replies | Gemini interrupts itself | Echo-cancel module, headphones, or push-to-talk |
| Google 7-day token expiry in Testing mode | Calendar and Mail stop | Detect the error and show a "Sign in again" chip |
| Browser not reporting MPRIS (Firefox setting off) | No media info | Check `media.hardwaremediakeys.enabled` in Firefox, or use Chrome/Chromium |
| Google refuses "In production" unverified for the restricted Gmail scope | Weekly sign-in | Fall back to Testing mode with the "Sign in again" chip |
| No global hotkeys on Wayland | Shortcut doesn't work | Bind the CLI command through COSMIC's custom shortcuts |
| Privacy (mic, mail content sent to Gemini) | Data leaves the PC | Mic only active when you tap or hold; mail is only sent to Gemini when you ask; no telemetry |

---

## 9. Decisions (18 Dec 2026)

- Notch look: **both**, switchable in settings (`hanging` over the panel showing the clock, or `floating` below the panel). Default: `hanging`.
- Google account: **personal Gmail**.
- Media: **YT Music in the browser, and any other MPRIS player**. No like button.
- Language: **English only** for now.
- GPU: draw everything on the RTX via GTK4's renderer (3.2).
- The assistant tab is called **AI** (tab "✦ AI", command `cosmic-notch ai`, `gemini` kept as an alias); it still says it runs on Google Gemini. Look: a gradient glow ring around the notch (calm while the tab is open, bright and turning while it thinks or answers, still visible when the notch is closed), a gradient greeting, ✦ answers, a gradient input outline and send button.
- **Control center:** the notch replaces COSMIC's top bar (quick settings, power menu, workspaces and tiling, tray icons), built as phase 5 before AI actions, so the actions reuse its backends. The notification history list isn't carried over.
- Aya Notch was studied for ideas (18 Dec 2026, `docs/aya-notch-study.md`). Taken: thin notch, idle slots, hover/click trigger, last tab, slim/card peeks, accent glow, lyrics offset, Gemini quick actions, `-latest` model aliases. Later: rotating glances, volume peek, file shelf, lyrics styles.

- **19 Dec 2026:** prayer times dropped (not wanted).
- **19 Dec 2026, scope:** a super controller for the whole PC. Every module of Aya Notch's list is in (Music, Ask Aya → our AI, Focus, Phone transfer, Quick log, Water, Shelf, Clipboard, Home, Tasks, Reminder, Finance, Control, Calendar, Weather, Retro cassette, One-line notifications), plus **Google Drive** and the extras in 11.7. Already built: Music, AI, Control, Calendar, Tasks (Google Tasks in the Calendar tab).

## 10. Open questions

- Should the Gemini chat history be saved between sessions, or cleared each time? (Default for now: cleared.)
- **Finance (11.5):** a stock/crypto/currency watchlist (assumed), or a spending log, or both?
- **Phone transfer (11.4):** LocalSend (simple, open, needs the LocalSend app on the phone) or KDE Connect (also syncs phone notifications, battery and clipboard; needs the KDE Connect app)? Assumed: LocalSend first.
- **Notifications (11.1):** mirror COSMIC's notifications in the notch (assumed), or replace COSMIC's notification daemon so the notch is the only place they show?
- **Clipboard history (11.3):** in memory only (assumed, cleared at logout) or saved to disk?
- Wake word ("Hey Gemini") without pressing anything? It's possible later with an offline wake-word engine, which could run on the RTX, but it means the mic is always listening locally. Stretch goal.

---

## 11. Super controller: phases 8–16

Each module is a tab, a page inside a tab, an idle slot, a peek or an AI tool (often several). New tabs can be hidden and reordered in `[tabs]` (11.8), so the tab bar stays short. Every new setting gets a config key and, where it's used day to day, a tile on the Control tab's Notch page.

### 11.1 Notifications, reminders, water (phase 8)
One **scheduler** (`schedule` module: timers that survive restarts, stored in `~/.local/share/cosmic-notch/schedule.json`) and the existing **peek** engine serve all three.
- **One-line notifications:** watch the session bus for `org.freedesktop.Notifications.Notify` calls (`BecomeMonitor`, own user only) and show each as a slim peek (app icon, summary, body cut to one line), width following the text. COSMIC's own popups stay as they are; `notifications = "notch" | "both" | "off"`. Respects Do Not Disturb. Clicking it focuses the app's window (via the window list in 11.7). Option for later: become the notification server ourselves, which would allow action buttons in the notch.
- **Reminders:** "in 20 min", "at 18:00", "tomorrow 9:00", with an optional repeat. Added from a small entry in the Home tab or by the AI (`reminder_add`, `reminder_list`, `reminder_cancel`). When due: a peek that stays until clicked, plus a soft sound (`canberra-gtk-play` or a bundled original sound).
- **Water:** goal per day (e.g. 8 glasses), a reminder every N minutes during set hours, a one-click "+1 glass" on the peek and the Home tab, daily history.

**As built (phase 8):** a new **Home** tab (first tab, wide like Control) with reminders (type "stretch in 20 min", "call mom at 6pm", "standup tomorrow 9:15"), the water count and the last 30 notifications. Weather was pulled forward from phase 12: the Home tab header shows the full day and date with the weather (city typed there or in `[weather]`), the Control tab shows it beside the date, the closed notch has a `weather` slot, and the AI has a `weather` tool. Notifications from every app, browser sites included (WhatsApp Web shows as "WhatsApp" with the contact's photo), peek as one line unless Do Not Disturb is on; peeks queue behind each other, and reminders wait for the notch to close. AI tools: `reminder_add`, `reminder_list`, `reminder_cancel`, `water_log`. Not yet: clicking a notification to focus its app (needs the window list from 11.7).

### 11.2 Focus and quick log (phase 9)
- **Focus (Pomodoro):** work/short break/long break lengths, cycles. While it runs the closed notch shows a thin progress ring and mm:ss on one side; Do Not Disturb turns on automatically (and back off after); a peek at each switch. Stats per day. AI tools `focus_start`, `focus_stop`.
- **Quick log:** a one-line entry ("ate lunch", "idea: …") that lands with a timestamp in a Markdown file per day (`~/Documents/Notch log/2026-12-19.md`, folder configurable). Today's entries show under it. AI tool `log_add` ("log that I took my medicine").

**As built (phase 9):** a **Focus** tab: the timer (Start, or 15/25/50-minute chips; Pause, Skip, Stop; today's rounds and minutes) and the quick log (entry, today's notes, Open folder). While it runs, the closed notch shows a ring and the time left on the right; Do Not Disturb goes on for focus rounds and back off for breaks, on Stop, and when the notch quits (only if the timer turned it on). Peeks with a sound when a round or break ends. AI tools: `focus` (start/pause/resume/skip/stop/status), `log_add`, `log_today`.

### 11.3 Clipboard and shelf (phase 10)
- **Clipboard history:** needs a Wayland data-control protocol (`ext-data-control-v1` or `zwlr_data_control_manager_v1`); first task is checking which one cosmic-comp offers and whether it must be switched on. Keeps the last 50 text and image items in memory, with pinning and search; click to copy again. Skips items password managers mark as secret (`x-kde-passwordManagerHint`), and has "Clear history".
- **Shelf:** drop files (or text) onto the notch to park them; drag them out again into any app. Per item: open, show in folder, copy path, send to phone (11.4), upload to Drive (11.6), remove. Kept until removed (paths only, files aren't copied). First task: confirm drag-and-drop onto a layer-shell surface works on COSMIC (noted as a risk in the Aya study).

**As built (phase 10):** a **Shelf** tab (between Focus and Control, 700 px wide) holds both.
- **Clipboard:** `src/system/clipboard.rs` binds `ext-data-control-v1` (COSMIC offers it with no setup) on its own Wayland connection. It reads each new selection as text (UTF-8 first) or PNG, caps text at 200k characters and images at 20 MB, and skips password-manager secrets. The primary selection is ignored. History is in memory only: 50 items plus pinned ones, at most 10 images, and a repeat moves to the top. Pinned items come first, with search. A click, or Enter in the search field, copies the item back, closes the notch and peeks "Copied". Clear keeps pinned items.
- **Shortcut:** `cosmic-notch clipboard` opens the tab with the search focused (bind it to Super+V); it closes when focus leaves.
- **AI tools:** `clipboard_recent` (text only, last 10) and `clipboard_copy`.
- **Shelf:** dropping files anywhere on the notch, closed or open, opens the Shelf and adds them. Any drag reaching the notch opens the Shelf at once. While closed, the whole reserved strip at the top (760 px wide) takes drags, not just the pill; hover and click still count only over the pill. Only paths are kept, in `shelf.json` (max 40); missing files are dropped on load. Each row shows a thumbnail or type icon, size and folder. A click opens the file, and dragging hands it out as a file list plus its path as text. Hover actions: show in folder, copy path, remove. The notch stays open while a file is dragged over it or out of it.
- **Left for later:** dropped text and links (files only for now), and the send-to-phone and Drive actions (phases 11 and 13).

### 11.4 Phone transfer (phase 11)
Send and receive files and text with the phone over the local network.
- Assumed protocol: **LocalSend** (open, HTTPS on the LAN with multicast discovery; the phone runs the free LocalSend app). Our own implementation of the protocol in Rust, no extra daemon.
- Received files go to `~/Downloads` with a peek (open / show in folder); incoming transfers ask first unless the phone is trusted.
- Alternative (open question): **KDE Connect** via `kdeconnectd` over D-Bus, which also brings phone notifications, battery and "find my phone".

**As built (phase 11):** our own LocalSend v2 implementation, in `src/localsend/`.
- **Discovery:** multicast announces on 224.0.0.167:53317, at start, every 2 minutes and whenever the Shelf tab opens. Others' announces are answered with an HTTPS `register` call, with a multicast reply as the fallback.
- **Server:** HTTPS on TCP 53317 with a self-signed certificate made by rcgen. The certificate and key are kept in the keyring, so the fingerprint stays the same between runs.
- **Receiving:** `prepare-upload` asks in a card at the top of the Shelf tab. It also shows a peek with a sound when the notch is closed, and declines after 90 s. The card has an "Always accept from this device" option; trusted fingerprints are saved in `localsend.json`.
  - Files stream into Downloads (`[phone] folder`). Names are sanitised, folders are kept, existing files aren't overwritten, and the SHA-256 is checked when one is given.
  - Received items are added to the shelf.
  - A text message (one `text/plain` file with a `preview`) is copied to the clipboard, and the reply is 204.
- **Sending:** each device has a chip under the shelf; dropping files on a chip sends them. File and clipboard rows have a phone button; with several devices it asks which one. Folders are sent as their files. Progress and a Cancel button are shown. A PIN asked by the receiver isn't supported yet; the error says to turn it off.
- **AI tools:** `phone_send` (text or path, optional device) and `phone_devices`.
- **Config:** `[phone]` enabled, alias (default: the hostname), folder, port. Changes apply on restart.
- **Tested:** a loopback test sends text, a 3 MB file and a nested folder over real HTTPS to our own server. A fake phone script checked multicast discovery and `register`. Not yet tried against a real phone.

### 11.5 Home, weather and finance (phase 12)
- **Home tab:** the day at a glance and the default first tab: clock and date, next event, open tasks, unread count, weather, focus and water progress, now playing. Each card opens its tab.
- **Weather:** Open-Meteo (free, no key). Location from `[weather] city` or coordinates; no IP lookup without asking. Now, today's high/low and the next hours; an idle slot ("☁ 21°") and an optional rain peek. AI tool `weather`.
- **Finance (assumed: watchlist):** stocks, crypto and currency pairs with price, day change and a small sparkline; an idle slot that rotates through them. Sources: CoinGecko (crypto), Frankfurter (currencies), and for stocks a source with a free key (Alpha Vantage or Finnhub), so no scraping. AI tool `quote`. A spending log can join later (open question).

**As built (phase 12):**
- **Home tab:** four cards under the day and weather, each opening its tab:
  - Next: the event now or next, "Now · ends in 15 min" or "in 25 min".
  - Tasks: open count and the first task.
  - Mail: unread count and the newest sender.
  - The last card is the focus timer while it runs, otherwise now playing.
- **Watchlist** (`src/finance.rs`): up to 4 chips on Home, each with price, day change and a sparkline; a click opens its page.
  - Crypto: CoinGecko, one call for all, 24 h change and a 7-day sparkline.
  - Currency pairs: Frankfurter's 30-day series, change since the previous ECB rate.
  - US stocks: Finnhub with a key pasted on Home and kept in the keyring; the sparkline is today's prices as polled.
  - A `markets` slot for the closed notch shows each entry for 6 s, sized to the widest so the pill doesn't jump.
  - AI tool `quote`: one symbol, or the whole watchlist.
  - Config: `[finance] watch, currency, poll_min`.
- **Tabs:** `[notch] tabs` picks which tabs show and in what order, applied live. There are chips on the Control tab's settings page; hiding keeps the order, and at least one tab stays.
- **Other changes:** the surface is now 560 px tall, since the Home tab grew. In this GTK, a child of a hidden box can't be shown, so visibility is set parent first.

### 11.6 Google Drive (phase 13)
- A **Drive** page (in the Mail tab or its own tab): recent files, search, starred; click opens in the browser; "copy link".
- Upload from the shelf or by dropping a file on the Drive page.
- AI tool `drive_search` ("find my resume on Drive" → results, opens the chosen one).
- Scopes: `drive.readonly` to see and search everything, `drive.file` to upload. Both are added to the consent screen and need one more sign-in; the Drive API must be switched on in Google Cloud.

**As built (phase 13):** a **Drive** tab between Mail and Focus, from `src/google/drive.rs` and `ui/views/drive.rs`.
- **Browsing:** Recent / Starred chips, search (name or content), refresh and "open Google Drive". A click opens a file in the browser; hovering shows "copy link". Rows show edited time, size and the owner if it isn't you.
- **Uploading:** files dropped on the tab go to My Drive (a resumable upload streamed in one go, with progress), and the link is copied. The notch stays on Drive while you drag. Shelf files have an "Upload to Google Drive" button. Folders aren't uploaded yet.
- **Sign-in:** the Drive scopes `drive.readonly` and `drive.file` are added to the sign-in. Drive runs as its own service, so an older sign-in without them gives "Drive needs one more permission", with a "Sign in again" button, without signing Calendar and Mail out. A Drive API switched off in Google Cloud gets its own page with a link and Try again.
- **AI tool:** `drive_search` (no query: recent files); `open_url` opens the result.
- **Off by default** (since phase 14): `[google] drive = true` brings back the tab, the Shelf's upload button and the AI tool, and adds the Drive scopes to the next sign-in.

### 11.7 Super controller extras (phase 14)
- **App launcher:** type to search installed apps (`.desktop` files), recent apps first; AI tool `open_app`.
- **Window switcher:** every open window, from `ext-foreign-toplevel-list-v1` plus COSMIC's toplevel-management protocol: activate, minimise, close, move to workspace. AI tools `list_windows`, `focus_window`.
- **Screenshots and recording:** area / window / screen through the XDG screenshot and screencast portals; the result lands on the shelf.
- **System monitor:** CPU, RAM, disk, network speed, temperatures and the RTX's load, VRAM and temperature (NVML); idle slots and a Control tab page. AI tool `system_stats`.
- **More AI tools** for all of the above, so the whole PC can be run by voice.

**As built (phase 14):**
- **Apps tab** (`ui/views/apps.rs`, `apps.rs`):
  - One search covers installed apps (GIO, Flatpak included) and open windows; Enter opens the best match.
  - Apps you open from the notch rank first (`apps.json`; a count that halves every two weeks).
  - Clicking an app switches to its window when it's open; right-click starts a new one. A dot marks apps that are running.
  - Shortcut: `cosmic-notch apps`.
- **Windows** (`system/windows.rs`):
  - A separate Wayland connection uses `ext-foreign-toplevel-list-v1`, `zcosmic_toplevel_info_v1` (state and workspace) and `zcosmic_toplevel_manager_v1`.
  - Actions: focus, minimise/restore, maximise, move to workspace (`move_to_ext_workspace`) and close.
  - The list is ordered by last use.
- **Capture** (`capture.rs`):
  - Screenshots go through the Screenshot portal (COSMIC's area/window/screen picker). They're saved in ~/Pictures/Screenshots, copied to the clipboard and added to the Shelf.
  - Recording uses the ScreenCast portal for a PipeWire node, then `gst-launch-1.0` (NVENC `nvh264enc`, else VA-API, openh264 or x264) writes MP4 to ~/Videos/Screencasts. There's no sound.
  - While recording, the closed notch shows a pulsing red dot and the time. Stop from the Apps tab, by running `cosmic-notch record` again, or through the AI.
  - CLI: `cosmic-notch screenshot` and `cosmic-notch record`.
- **System monitor** (`sysmon.rs`, `ui/views/monitor.rs`):
  - A third Control page shows CPU (and temperature), RAM, the GPU (load, temperature, watts) and VRAM through NVML. It also shows disks, network speed, the SSD temperature and the busiest programs.
  - It samples only while the page or a `gpu` / `net` / `temp` idle slot shows the numbers.
  - A GPU that runtime PM has put to sleep stays asleep.
- **Notifications:** clicking one in Home brings its app to the front. For a web app, that's the browser window whose title names it; if nothing is open, the app starts.
- **AI tools:** `open_app`, `list_windows`, `window_action`, `system_stats`, `screenshot` and `screen_record`.

### 11.8 Looks (phase 15)
- **Music styles:** clean (today), **retro cassette** and **vinyl**. Original drawings in GSK whose reels or record turn with the real playback position, pausing with the music.
- **Peeks:** slim (one line, today) or card (icon, title, body).
- **Tabs:** `[tabs] order = ["home", "music", "calendar", "mail", "control", "ai"]`; leaving one out hides it.



**As built (phase 15):** the user preferred a new player layout to the retro styles.
- **Music tab** (`ui/views/media.rs`):
  - The cover sits big on the left, with the title and artist under it.
  - Top right: the player switcher, the bars and the lyrics.
  - Bottom right: a wave seek bar, the times, and shuffle / previous / play / next / repeat.
  - Shuffle and repeat use MPRIS `Shuffle` / `LoopStatus` and are hidden for players without them, such as browsers.
- **Lyrics** (`ui/views/lyric_scroll.rs`):
  - A column whose current line glides to the middle (ease-out, 450 ms); the lines around it dim with distance.
  - The top and bottom edges fade through a GSK mask (`FadeBin`).
  - Plain lyrics show the same way, scrolled by hand.
- **Wave seek bar** (`ui/views/wave.rs`):
  - Three translucent layers up to the playhead. The outline comes from the song's name (the audio isn't decoded), so each song keeps its shape.
  - It sways while playing and settles when paused. Click or drag to seek.
- **Record:** clicking the cover turns it into a vinyl record (`ui/views/vinyl.rs`). The album art becomes the label; there are grooves, and the sheen stays put while the disc turns.
  - It turns at 33⅓ rpm while playing, spins up in about half a second and coasts to a stop on pause.
  - A click switches back; the choice is kept in the data dir's `music-disc` marker file.
- **Background:** the open Music tab fills with the album's colour (`Fill::Tinted`), dimmed so white text stays readable.
- **Debug:** `COSMIC_NOTCH_DEBUG_MUSIC=1` plays a made-up song with synced lyrics.

### 11.9 Mac look and privacy dots (phase 16)
**As built:** `[notch] look = "mac"` (the default) or `"cosmic"`. Changing it applies on save.
- **Icons** (`ui/look.rs`, `ui/icon_set.rs`, `assets/icons/`):
  - 135 Phosphor icons (MIT), saved under the freedesktop names the code already uses.
  - At startup they are written as a small `CosmicNotch` icon theme in the cache dir, which inherits from the desktop's theme so app icons still come from there.
  - The notch's own `gtk-icon-theme-name` setting switches to it. Only this process is affected.
- **Font:** Inter (OFL, `assets/fonts/`) is added to fontconfig for this process only, before GTK starts.
- **Accent and CSS:** macOS's system blue (#0A84FF) replaces COSMIC's accent. CSS on top gives:
  - macOS-like weights and tracking;
  - a segmented tab bar;
  - frosted Control Center tiles;
  - white music controls.
- **Glass** (`ui/shape.rs` `set_glass`, `ui/blur.rs`):
  - The closed notch stays solid black.
  - Opening, it turns to smoked glass (64 % opaque) with a top sheen and a hairline edge. The album tint in Music becomes tinted glass.
  - Real blur comes from cosmic-comp through `ext_background_effect_v1`, sent on GTK's own Wayland connection (`gdk4-wayland`). The blur region follows the pill each frame, with corners made of 2 px strips.
  - Without the protocol the glass is 88 % opaque instead.
- **Privacy dots** (`system/privacy.rs`):
  - The closed notch shows a red dot at its right end while the camera is in use, and an orange one for the microphone alone. A peek says "Camera on · <app>".
  - Camera: polls `uvcvideo`'s module refcount each second. It must stay up for two polls, so PipeWire probes don't flash. The app is found from `/proc/*/fd`, skipping PipeWire and WirePlumber.
  - Mic: an ALSA capture substream in the RUNNING state.
  - `COSMIC_NOTCH_DEBUG_CAMERA=1` fakes the camera.

### 11.10 Camera mirror and resource use (phase 16)
**Camera mirror** (`camera.rs`, `ui/views/camera.rs`):
- A Camera square in Control (next to Lock, Screenshot and Power) opens a live, mirrored preview with a shutter button.
- Photos are full size, saved to `~/Pictures/Camera/Photo <time>.jpg`.
- The preview is `gst-launch-1.0 v4l2src ! decodebin ! … ! fdsink`, piping 480×270 RGBx frames at 15 fps into a `gtk::Picture`.
- A photo stops the preview, takes 12 frames so the exposure settles, keeps the last one, then restarts the preview.
- The camera runs only while the page shows. It stops on Back, on another tab, or when the notch closes.
- If another app holds the camera, the page says so (from the privacy watcher) and retries once it's free.
- The privacy watcher names our own `gst-launch` child "Mirror".
- `COSMIC_NOTCH_DEBUG_CAMSRC=test` shows a test pattern; `COSMIC_NOTCH_DEBUG_EXPAND=control:camera` opens the page.

**Resource use (measured 19 Dec 2026):** release build, one core = 100 %.

| State | CPU |
|---|---|
| Closed, idle or with music | 0.4 % |
| Control or Home open | 0.2–0.7 % |
| Music open | 10 % |
| Music open, record view | 16 % |
| Camera mirror (GStreamer included) | 7 % |

- RSS is about 180 MB, about 55 MB of it the process's own memory; the rest is shared GTK and Mesa libraries.
- **Fixed:** turning on `gdk4-wayland` switched every Wayland connection to the system libwayland backend. There an empty read reports success, so the clipboard, windows and workspaces loops never cleared tokio's readiness and each spun a full core (300 % in all). `system::wl_pending` now polls the socket before clearing.
- **Why Music costs more:** with GTK 4.14's NGL renderer, each repaint of the open notch costs a few ms of main-thread time, whatever moved.
- **What keeps it down:**
  - The pill's path, glass and edge are cached render nodes, so GTK's node diff sees them unchanged.
  - The wave draws with GSK paths, not Cairo.
  - The record turns one pre-rendered texture.
  - Bars, wave and record draw on the same 30 fps slots (`bars::FRAME_US`) and so share each repaint.
- **Renderers compared on the record view:** NGL 38 %, GL 75 %, Vulkan 95 %. NGL stays.

### 11.11 Voice and accent picker
- The AI tab's header has a settings button that swaps the chat for a **Voice** page (`ui/views/voice_settings.rs`). It's a page rather than a popover, so the notch can't close under the pointer.
- **Accent:** American, British, Indian or Australian. Each sets `languageCode` and adds a line to the voice prompt (`gemini/voices.rs`), since native-audio models follow the prompt more closely than the code.
- **Voice:** all 30 Gemini Live prebuilt voices, with Google's one-word styles, filterable by female or male.
- **Saving:** a pick writes `[gemini] voice` / `accent` to `config.toml` and applies to the next voice chat.
- **Play sample:** a short Live session with `Setup.sample`. It sends the line as a typed turn, never sends the mic, plays the answer, then closes.
- **Tests:** `live_voice_sample` (opt-in) checks that a typed line comes back as audio.
- **Debug:** `COSMIC_NOTCH_DEBUG_EXPAND=gemini:voice` opens the page.

### 11.12 Start at login, one at a time
- `scripts/autostart.sh [install|start|stop|restart|status|uninstall]`.
  - **install:** builds a release and installs it to `~/.local/bin/cosmic-notch`, adds the launcher `~/.local/bin/cosmic-notch-session` and `~/.config/autostart/cosmic-notch.desktop`, then starts the notch if none runs.
  - **Login:** systemd's XDG autostart generator turns the entry into `app-cosmic\x2dnotch@autostart.service`, tied to the graphical session, so logout stops it.
- **One at a time:**
  - The notch owns `org.cosmicnotch.Notch` on D-Bus (GApplication). A second launch hands its command over and exits in about 30 ms.
  - The launcher also holds a flock, so a second launcher exits too.
- **Crashes:** the launcher restarts a crashed notch, up to 5 times in 2 minutes. Then it gives up and runs `restore-panel`, so the desktop keeps a bar.
  - It doesn't restart when the session is gone (logout) or after a normal quit.
  - The log is `~/.local/state/cosmic-notch/notch.log`.
- **`cosmic-notch quit`:** closes the running notch through the normal shutdown.
- **Helpers die with the notch:** `pactl subscribe` and the GStreamer pipelines get `PR_SET_PDEATHSIG` (`ui::die_with_notch`). Before, every exit or crash left an orphaned `pactl` behind.
- **build.rs:** reruns when `HOME` changes, since the rpath is built from it.

### 11.13 Polish and ship (phase 16)
**As built:**
- **Fullscreen hide:** `[notch] hide_in_fullscreen = true` (default).
  - The notch fades out and becomes click-through while the focused window is fullscreen on the workspace showing on the notch's monitor (`fullscreen_here`, from the window list).
  - Peeks wait until it ends. A shortcut still opens the notch over the fullscreen window, and it fades again on close.
  - Not tested against a real fullscreen window yet; the decision logic is unit-tested.
- **`.deb`:** `packaging/build-deb.sh` builds `target/deb/cosmic-notch_<version>_amd64.deb`.
  - Contents: `/usr/bin/cosmic-notch` (stripped) and the launcher; gtk4-layer-shell bundled in `/usr/lib/cosmic-notch` (rpath `$ORIGIN/../lib/cosmic-notch`, set through `COSMIC_NOTCH_RPATH` in build.rs, in a separate target dir); `/etc/xdg/autostart/cosmic-notch.desktop`; an app-library entry (`cosmic-notch toggle`); an original icon; and `copyright`.
  - Depends comes from dpkg-shlibdeps, plus `pulseaudio-utils`. GStreamer and the portal are Recommends.
  - The `prerm` hook, on remove, closes packaged notches and runs `restore-panel` for each user, except those who keep a `~/.local/bin` copy.
  - The package was unpacked and run (bundled library found, launcher works); `sudo apt install` itself isn't tested here.
- **Docs:** README.md (features, install, setup, settings, shortcuts, troubleshooting, credits).
- **LICENSE:** GPL-3.0 (see 4.12).
- **Restart the notch:** the ↻ button at the end of the tab chips on Control's notch settings page, or `cosmic-notch restart` (`src/restart.rs`).
  - Under the session launcher, the notch exits with 75. The launcher exports `COSMIC_NOTCH_LAUNCHER=$$`, and the notch checks that this PID is its parent. The launcher then starts it again at once, without counting a crash.
  - Started any other way, the notch leaves a `setsid sh` helper. The helper waits up to 10 s for the old PID to go, then runs `current_exe()` (" (deleted)" stripped), so a rebuilt binary is picked up.
  - Both paths were tested with the dev app ID.
- **Not done:** a settings panel beyond Control's notch page (the rest is in `config.toml`, applied on save). Error and limit states are the ones built in earlier phases: Gemini falls back to another model, and Google, phone and weather errors show in their tabs.
