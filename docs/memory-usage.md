# Memory use in the tray (study, 2026-12-19)

Aktar 0.27.0 used about 180 MB (private bytes, whole process tree) on
Windows while sitting in the tray with nothing open, about 2.5 times
ShareX 22.5. This is what costs that memory, what was tried on the
`ram-study` branch and what each change gives.

## Why

`setup()` created the tray panel at launch, hidden, and kept it for the
whole session (Alt+F4 and clicks outside only hide it). One webview means a
whole engine behind it:

- Windows: WebView2's browser, GPU, network and storage utility, crashpad
  and renderer processes (6 `msedgewebview2.exe` next to `aktar.exe`).
- Linux: a `WebKitWebProcess` (about 180 MB PSS for the hidden panel) and a
  `WebKitNetworkProcess`.

Settings, the Library and the other windows are created on demand and
destroyed when closed (`windows.rs`, `captures/`, `recording/`), so they
only cost memory while open. Nothing else creates a webview at launch.

Each renderer also loaded the whole frontend: one 7 MB script with every
window's code and all 17 UI languages (5.3 MB of it is the language
tables).

## Changes tried (`ram-study` branch)

1. **Frontend split** (`src/main.tsx`, `src/lib/i18n.tsx`): each window
   imports only its own screen, and only the UI language's string table is
   loaded (each language is its own chunk). The first render waits for the
   language, so Turkish no longer flashes in English first.
2. **Lazy panel** (`src-tauri/src/panel.rs`, `lib.rs`): the panel is created
   the first time it's shown. `panel::show` creates it when it's missing
   (on the async runtime, like `windows::open`, since creating a webview on
   the main thread deadlocks on Windows), keeps it hidden until its page has
   reported its height (at most 1.5 s), then shows it.
3. **Release a hidden panel** (`panel.rs`): 5 minutes after it was hidden
   (60 s in the study), the
   panel window is destroyed. Any show or hide in between cancels that (a
   generation counter); it's skipped while the panel's file picker is open.
   With no webview left, WebView2's whole process tree exits.
4. **Suspend a hidden panel** (Windows, experiment): on hide,
   `ICoreWebView2Controller::SetIsVisible(false)`, memory target level Low
   and `TrySuspend`; undone on show (needs `webview2-com`, the version wry
   already builds).
5. **Browser arguments** (Windows, experiment, through
   `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` with wry's own defaults kept):
   `--in-process-gpu` and `--enable-low-end-device-mode`.

For the study, one build switched between these with environment variables
(`panel::study`, removed before shipping along with 4 and `webview2-com`): `AKTAR_STUDY_EAGER_PANEL=1` creates the
panel at launch as before, `AKTAR_STUDY_PANEL_RELEASE_SECS=n` sets the
release delay (0 = never), `AKTAR_STUDY_SUSPEND_HIDDEN=1` turns on 4.

## Method

`scripts/measure-memory.ps1` (Windows) and `scripts/measure-memory.sh`
(Linux) start a build with `--autostart` (the sign-in launch: nothing
opens) and sample the whole process tree in fixed states:

| State | What happened before the sample |
|---|---|
| idle | 30 s after launch, nothing opened |
| panel | panel opened once (`aktar --panel`), closed with WM_CLOSE (= Alt+F4, hides it), 20 s later |
| panel-late | the same, 75 s after closing (after the 60 s release) |
| windows | then panel opened and closed again, Settings and the Library opened (`aktar://settings`, `aktar://library`) and closed, 20 s later |
| windows-late | 75 s after closing them |

Three runs per variant, medians below. Windows: private bytes (commit) and
private working set (Task Manager's Memory column), on aktar-win (i5-7300HQ,
24 GB, Windows 11, WebView2 159), run in the desktop session through the
AktarQA scheduled task. Linux: PSS (shared pages split between the
processes), on the Hyper-V Ubuntu 26.04 VM (WebKitGTK 2.52), on an Xvfb
display (the VM's KDE session was broken; WebKit renders with llvmpipe
there as on the real session, since the VM has no GPU). Release builds
(`pnpm tauri build --no-bundle`) of main (4c1f6bb) and of `ram-study`, both
with identifier `com.getaktar.windows.qa` so the installed app's data and
single-instance lock stay out of it.

Latency is from starting `aktar --panel` until the panel window is visible.
It includes handing the argument over to the running copy (about 60-70 ms
on Windows, about 110 ms on the VM: the baseline's number). A newly
created panel only shows once its page has rendered, so its number is
"content on screen". Settings and Library numbers are window visible only
(their page loads after), so they aren't comparable to the panel's.

## Results

### Windows, private MB / Task Manager MB (processes)

| Variant | idle | panel | panel-late | windows | windows-late |
|---|---|---|---|---|---|
| main (baseline) | 185 / 126 (7) | 180 / 122 | 176 / 117 | 194 / 132 | 190 / 114 |
| 1 split only (panel at launch, kept) | 170 / 112 (7) | 166 / 109 | 162 / 104 | 175 / 114 | 172 / 86 |
| 1+2 lazy, kept | **38 / 24 (1)** | 169 / 111 (7) | 162 / 103 | 177 / 115 | 173 / 86 |
| **1+2+3 lazy, released after 60 s** | **38 / 25 (1)** | 170 / 110 (7) | **42 / 29 (1)** | 195 / 124 (7) | **44 / 17 (1)** |
| 1+2+4 lazy, kept, suspended | 38 / 24 (1) | 165 / 98 (7) | 164 / 38 (7) | 179 / 72 | 176 / 22 |
| 1+2+3 + `--in-process-gpu` | 38 / 25 (1) | 158 / 104 (6) | 41 / 28 (1) | 167 / 108 (6) | 43 / 16 (1) |
| 1+2+3 + `--enable-low-end-device-mode` | 37 / 24 (1) | 165 / 107 (7) | 40 / 27 (1) | 187 / 125 (7) | 44 / 19 (1) |

### Linux, PSS MB (processes)

| Variant | idle | panel | panel-late | windows | windows-late |
|---|---|---|---|---|---|
| main (baseline) | 325 (3) | 445 | 445 | 461 | 458 |
| 1 split only | 315 (3) | 438 | 433 | 440 | 439 |
| 1+2 lazy, kept | **115 (1)** | 439 (3) | 439 | 448 | 448 |
| **1+2+3 lazy, released after 60 s** | **116 (1)** | 438 (3) | **188 (2)** | 446 (3) | **195 (2)** |

On Linux the network process stays after the release (about 70 MB PSS); the
web process goes. Closing Settings or the Library alone frees little on
Linux, as WebKit keeps the shared web process while any webview lives.

### Panel open latency, median ms (runs)

| Variant | Windows first open | Windows open again | Linux first open | Linux open again |
|---|---|---|---|---|
| main (panel always there) | 72 (72, 93, 71) | 62 | 110 | 115 |
| lazy, kept | 814 (884, 814, 754) | 56 (still there) | about 700 (1336, 649, 663, 721, 736) | 118 |
| lazy, released (after the release) | 731 | 736 (710-739) | about 700 | about 600 (598, 607, 1335) |
| lazy, suspended (open again) | 769 | 81 | | |

So a panel that has to be created takes about 0.7 s more to appear than a
kept one, on this 2017 laptop CPU and on the VM. Two Linux runs measured a
negative time (the VM's wall clock was adjusted mid-run); they're left out,
and the script now uses the monotonic boot clock.

## What each change gives

- **Lazy panel: the big one.** Idle in the tray drops from 185 to 38 MB
  private on Windows (one process instead of seven) and from 325 to 115 MB
  PSS on Linux. That's below ShareX's 70 MB. It costs about 0.7 s on the
  first panel open after launch.
- **Release after 60 s hidden:** brings the app back to the idle number
  after it has been used (42-44 MB Windows, 188-195 MB Linux) instead of
  staying at 160-190 MB / 440 MB forever. Every open after a release pays
  the 0.7 s again.
- **Frontend split:** 10-20 MB less per open window on both platforms, and
  the page starts faster. No downside seen; worth shipping on its own.
- **Suspend (memory target Low + TrySuspend):** commit stays the same
  (164 MB); only the working set is trimmed (Task Manager shows 38 MB, the
  pages are just paged out and come back on open). It keeps the instant
  reopen (81 ms) but frees nothing for real. Not recommended as the fix;
  at most a middle ground for the minute before the release.
- **`--in-process-gpu`:** one process and about 10 MB less while a window
  is open; nothing when idle. A GPU crash would then take WebView2's
  browser process with it. Not worth the risk for 10 MB.
- **`--enable-low-end-device-mode`:** no clear gain. Drop it.

## Risks of lazy creation and release

Device QA on aktar-win (2026-12-20, release build with 7576da9) measured
latency to the first frame with content rather than to the window appearing:
a newly created panel shows its content after about 1.1-1.2 s (the
0.73-0.81 s above is when the window appeared, before the fix that waits for
the first paint). With no webview left (idle, or after the panel was
released), Settings and the Library also start WebView2 from scratch: about
1.2 s to content, against 0.4 s with the panel alive and 0.5 s on main.


- **First open after launch or release is about 0.7 s slower.** Mitigations
  if it feels slow: a longer release delay (5 min), or showing the window
  right away with its background colour instead of waiting for the page.
- **State held only in the panel page is lost on release:** text typed in
  an in-panel dialog (Share Once, rename) left hidden for 60 s, scroll
  position. The backend's queues (pending names, passwords, Share Once and
  limited upload requests) survive, and the page reads them when it mounts
  (`useLive` and the `take*Request` calls on mount in `Panel.tsx`), so
  those flows work when the panel is created by them. The release is
  skipped while the panel's own file picker is open (`showing_dialog`).
- **Events sent while there's no panel are not seen by it.** Nothing in the
  backend relies on the panel receiving them; it reloads everything when
  created. `updater::is_idle` already ignored a hidden panel.
- **Every path that shows the panel goes through `panel::show`**, which now
  creates it: tray click and double click, tray menu "open-panel", second
  launch, `--panel`, Share Once and Upload with a Download Limit from the
  tray, files waiting for a name or a password, `show_panel`,
  `finish_onboarding`, the first manual launch. `hide`, `set_height`,
  `toggle` and `remember_tray_rect` work without a window (the tray rect
  falls back to the primary monitor's scale).
- **Races:** a show while the window is being created shows it as soon as
  it's ready; a hide before that keeps it hidden and schedules its release;
  the release timer re-checks the generation and visibility before
  destroying.

## Recommendation

Ship 1 + 2 + 3 (split, lazy panel, release). Decided 2026-12-19: the release
delay is 5 minutes, so the panel stays instant while someone is actively
using it and memory goes back down after a break. The `panel::study`
switches, the suspend experiment and `webview2-com` are removed. Don't
change WebView2's browser arguments. Device QA before release: tray click
and double click, Share Once and download limit from the tray, rename and
password prompts, drag and drop onto a newly created panel, the first launch
(Welcome), on Windows and Linux (KDE and GNOME).

## Making the panel ahead of time (2026-12-20)

Two follow-ups to the lazy panel, both in `panel.rs` (`prepare`), so the
first open doesn't have to pay for making the panel.

**Hover prewarm (Windows).** When the pointer enters or moves over the tray
icon (`TrayIconEvent::Enter` / `Move`), the panel is made hidden if it isn't
there and isn't being made; nothing is shown. Move events keep coming while
the pointer rests there: `prepare` returns at once when the window exists or
is being made (`opening`, `preparing`), so it's made once. A prewarmed panel
that's never shown gets the same 5 minute release as a hidden one. It's made
without focus (`create(.., focused: false)`): made ahead of time with focus,
it took the keyboard from Settings when the switch below was turned on, so
Alt+F4 went to the hidden panel. A panel made to be shown right away still
takes the focus when it's made. A show while the prewarmed page is still
loading waits for its first paint, as a new panel does (`ready`). Linux tray
icons don't report the pointer, so there the setting is the answer.

**Keep the Panel Ready** (Settings > General > Startup, `keepPanelReady`, off
by default). On: the panel is made at launch, as before the study, and never
released (the release timer checks the setting before destroying). Turning
it on makes the hidden panel right away; turning it off gives a hidden panel
the usual 5 minute release. The help text says about 130 MB more on Windows
and about 250 MB on Linux (a kept panel against a released one, below).

Device QA on aktar-win (release builds with the QA identifier, 2026-12-20).
Latency is from the click (pointer gliding onto the icon in about 200 ms,
then resting there for the time given) to the panel window being visible;
the panel is only shown once its page has painted, so that's content on
screen, give or take one blank frame (below):

| Pointer on the icon before the click | Click to panel, ms (3 runs) |
|---|---|
| none (moved there and clicked at once) | 1175, 1209 (and 1834 on the first run after the build) |
| 300 ms | 748, 778, 816 |
| 800 ms | 273, 289, 356 |
| 1500 ms (prewarm done) | 25, 29, 34 |

Making the panel takes about 1.1 s on this laptop, so hovering saves what
the pointer rested, and from about 1.1 s on the open is as quick as a kept
panel. Showing a panel made ahead of time sometimes paints one blank frame
first (gone within about 100 ms); a panel shown more than about a second
after it was made never did.

| State (Windows, private MB, processes) | Result |
|---|---|
| idle 33 s after launch, nobody hovered | 39 (1), the same as without prewarm |
| prewarmed by hovering 1.5 s, never shown, after 5 min | 42 (1): released |
| pointer wiggled on the icon for 4 s | one panel window, the same handle throughout |
| Keep the Panel Ready, at launch | 168 (7), panel hidden |
| the same, 5.5 min after the panel was shown and hidden | 162 (7): kept |
| turned off in Settings, 5.5 min later | 40 (1): released |

On the Linux VM (Xvfb, `measure-memory.sh`, PSS MB, processes): with the
setting on, idle is 316-333 (3) against 114-136 (1) off, and a panel that
was opened stays at 434-455 (3) where off it goes back to 186-193 (2) after
the release; opening it takes 100 ms instead of 720-900 ms.

The Linux runs also showed that waiting for the first paint (7576da9) cost
Linux 1.5 s on every new panel: WebKitGTK runs no animation frames for a
window that isn't on screen, so the page never reported and the panel only
showed at `FIRST_SHOW_TIMEOUT` (1730-1890 ms). The page now reports at once
on Linux, as it did before (`Panel.tsx`), and the wait stays on Windows.

## Reproduce

```powershell
# Windows, in the desktop session (not over SSH)
pwsh scripts/measure-memory.ps1 -Exe src-tauri\target\release\aktar.exe -Label main -Runs 3 -Out memory.csv
```

```bash
# Linux, with an X11 display (Xvfb :5 works)
DISPLAY=:5 scripts/measure-memory.sh --exe src-tauri/target/release/aktar --label main --runs 3 --out memory.csv
```

Both take `NAME=VALUE` environment variables for the app (`-AppEnv` /
`--env`) and the settle times as parameters.
