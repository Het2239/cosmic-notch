# Aya Notch 1.3.3.0: design study

Studied 18 Dec 2026, for inspiration only. No code, icons or other assets from Aya Notch are used in cosmic-notch.

- File: `Aya-Notch-1.3.3.0-x64.zip` → `Aya-Notch-1.3.3.0-x64.exe`, sha256 `467c887b…ceac01`
- Method: static only; the program was never run. Tools: REA (`inspect-rust-binary` → `ev_4c994bbf…`, `inspect-pe-resources` → `ev_dcbed905…`), plus reading the UI text and source paths left in the binary.
- Labels: **Observed** = read directly from the binary. **Inferred** = my reading of what it means. **Unknown** = not answerable without decompiling.

## How it's built

| Fact | Status |
|---|---|
| A single native Windows exe (PE32+, x86-64, GUI), 15 MB, no installer | Observed |
| Written in Rust (rustc commit `48a229ce…`, from `/rustc/…` paths) | Observed (REA, inferred-kind) |
| No cargo-auditable dependency list; the crates below come from registry paths in panic messages | Observed |
| Drawing: `tiny-skia` (software rasteriser) + `resvg`/`usvg` (SVG icons) + Direct2D/DirectWrite (text) | Observed (crates and Win32 modules) |
| No GUI toolkit (no iced, egui or WinUI): it draws its own widgets with a hand-written `scene/`, `painter.rs` and `renderer.rs` | Inferred |
| Images: `png`, `zune-jpeg`, `image-webp`, `gif`; blur and filters via the `filtra` crates | Observed |
| Calendar: `ical-rs` (iCal/webcal links) plus `oauth.rs` / `calendar_sync.rs` (Google Calendar and Outlook) | Observed |
| JSON via `serde_json`; HTTP via WinHTTP (no reqwest or tokio) | Observed |
| Media: Windows media controls (SMTC), which play the role MPRIS plays on Linux | Observed |
| Resources: only icons and version info; UI assets are compiled into the code | Observed (REA) |
| UI text in Indonesian, English, Malay, Spanish and Portuguese | Observed |

It's much more than a notch. Its modules include a dock, top bar, sidebar, launcher, standby screen, widgets, wallpaper, snipping, finance, stocks, prayer times, Pomodoro and a file shelf. **We only take the notch ideas.**

## Notch ideas worth taking

Each idea comes from the app's own settings text (Observed). The last column is our decision.

| Aya Notch | What it does | For cosmic-notch |
|---|---|---|
| **Attached / Floating** shape | "Gap between the floating notch and the top of the screen. Default 6." | ✅ Already planned; same 6 px default |
| **Notch height** setting | "How thick the notch is when closed. Default 38." Range starts at 28 | ✅ Add `idle_height`, default 36, range 28–48 |
| **Narrow compact** | "Make the compact notch narrower." | ✅ Add `compact_narrow` |
| **Open trigger** | Hover or Click: "Choose what opens the panel when the notch is compact." | ✅ Add `open_on = "hover" \| "click"` |
| **Remember last tab** | "When the notch opens, it shows the tab you used last." | ✅ Add `remember_tab` |
| **Faster transitions** | "Shortens the notch open and close transitions." | ✅ Add `fast_animations` (also follows reduced-motion) |
| **Idle slots** | Left/right slots of the idle notch: clock, date, CPU, RAM, empty. "Using the right slot hides the music and timer indicators" | ✅ Add `idle_left` / `idle_right` slots: clock, date, cpu, ram, empty |
| **Thin notch** | "When another app covers the screen, the notch shrinks into a thin line at the top edge." | ✅ Better than hiding outright: thin line when a window is maximised, full hide only in true fullscreen |
| **Glance on thin notch** | "Every now and then the thin notch briefly opens to show the clock, battery, focus, tasks… Notifications always show first." | 🟡 Later: rotating glances (next meeting, unread count, track) |
| **Hide in full screen** | "For games, videos, and presentations." | ✅ Already planned |
| **Notification style** | Slim: one-line pill whose width follows the content. Card: big icon, title and body stacked | ✅ Our Peek gets both styles: `peek_style = "slim" \| "card"` |
| **Gradient colours** | Black, or a colour gradient. Soft: "black with a dim colored glow". Full: bright colour across the notch. Film grain option | ✅ `color = "black" \| "accent-soft" \| "accent-full"`, plus a grain toggle. We use the COSMIC accent |
| **Light notch mode** | Light background with dark text, for the notch and Ask Aya | 🟡 Optional; default stays black |
| **Lyrics timing offset** | "Increase if lyrics are late… 0 for default." | ✅ Add `lyrics_offset_ms` |
| **Lyrics privacy note** | Says plainly that title, artist and length go to lrclib.net | ✅ Same note in our settings |
| **Backup lyrics source** | NetEase (music.163.com) when lrclib has nothing | ❌ Skip for now (extra third party; lrclib is enough for English) |
| **Lyrics display styles** | Vinyl record or retro cassette | 🟡 Later; one clean style first |
| **Media controls follow player** | "Play/pause, previous, next, and seek follow what the active player supports." | ✅ Already planned (MPRIS `Can*`) |
| **Volume/brightness indicator** | Volume keys show a notch indicator in place of the OS popup | 🟡 Later: listen to PipeWire volume changes and show a peek (we can't replace COSMIC's OSD) |
| **Move notch / lock position** | Drag it left or right; a lock stops accidental moves; a button re-centres | 🟡 Later: `x_offset` setting |
| **Monitor choice** | "Choose the monitor for the notch." | ✅ Already planned (connector name) |
| **Ask Aya** | A slim ask bar in the notch, answers stream word by word, follow-up questions, plus quick actions **Summarise, Polish, Translate**. The Gemini key is entered in the notch and stored encrypted | ✅ Our Gemini view adds quick actions on the clipboard: Summarise, Polish, Explain |
| **AI providers** | Gemini (`gemini-flash-latest`, `gemini-flash-lite-latest`), OpenAI, Anthropic, OpenRouter | ✅ Use Google's `-latest` model aliases as our defaults, so renames don't break us. Gemini only |
| **File shelf** | Drop files on the notch to keep them for later | 🟡 Stretch goal (Wayland drag-and-drop onto a layer surface needs testing) |
| **Notch character / eyes** | Little eyes "say hello while the notch is idle" | ❌ Skip (gimmick) |
| **Compact preset pages** | Home, Music, Pomodoro, Shelf, Notifications; can be reordered | 🟡 Make our tab order configurable |

## Unknown without decompiling

- Exact animation curves and spring constants, hover delays and the sizes of each state. These are numbers in the code, not text.
- How it detects "another app covers the screen".

Getting these means decompiling with Ghidra, which isn't installed. It isn't worth it: we tune our own springs by feel in phase 1, and on COSMIC fullscreen detection works differently anyway (`zcosmic_toplevel_info_v1`).
