# Aktar for Windows and Linux

<p align="center">
  <img src="docs/logo.png" alt="Aktar logo" width="120">
</p>

<p align="center"><strong>Your files. Your storage. One shortcut away.</strong></p>

A notification area (system tray) app for uploading files to your own
S3-compatible storage. Drag a file onto the panel, paste from the clipboard,
or press a shortcut from anywhere, and get a public link back on your
clipboard. This is the Windows and Linux version of [Aktar for Mac](https://github.com/getaktar/mac):
one codebase, built for both.

## Install

**Windows 10 (1809 or later) or 11, x64**

- [Microsoft Store](https://apps.microsoft.com/detail/9PHJL211PWM7?mode=direct) (updates through the Store), or
- [Aktar-Setup.exe](https://github.com/getaktar/desktop/releases/latest/download/Aktar-Setup.exe):
  installs per user without admin rights and updates itself. It isn't code
  signed yet, so SmartScreen may warn: "More info", then "Run anyway".
  [Install guide](https://getaktar.com/windows/install/)

The Store copy and the .exe are separate installs; pick one.

**Linux x86_64, on X11 or Wayland**

| Package | For | Updates |
|---|---|---|
| [Aktar-x86_64.AppImage](https://github.com/getaktar/desktop/releases/latest/download/Aktar-x86_64.AppImage) | any distribution | itself |
| [Aktar-amd64.deb](https://github.com/getaktar/desktop/releases/latest/download/Aktar-amd64.deb) | Debian, Ubuntu, Mint | when you install the new .deb |
| [Aktar-x86_64.rpm](https://github.com/getaktar/desktop/releases/latest/download/Aktar-x86_64.rpm) | Fedora, openSUSE | when you install the new .rpm |

```bash
# AppImage (needs FUSE, which most desktops have)
chmod +x Aktar-x86_64.AppImage && ./Aktar-x86_64.AppImage

# Debian / Ubuntu
sudo apt install ./Aktar-amd64.deb

# Fedora / openSUSE
sudo dnf install ./Aktar-x86_64.rpm
```

Good to know before you start:

- The upload panel opens from the tray icon. KDE Plasma, Cinnamon and XFCE
  have a tray; Ubuntu's GNOME ships the AppIndicator extension, other
  GNOME setups need it (Fedora: `sudo dnf install
  gnome-shell-extension-appindicator`, then log in again). Without it,
  open Aktar from the app grid.
- Keys are kept in your system keyring (GNOME Keyring or KWallet).
- Wayland doesn't let apps own global shortcuts: add one in your desktop's
  keyboard settings for the command Aktar's Settings shows (for example
  `aktar --upload-clipboard`). On X11 the default `Ctrl+Shift+Alt+U` works.
- Upload and paste needs xdotool (X11), or wtype or ydotool (Wayland). On
  GNOME Wayland that means ydotool and the `input` group, see
  [Linux](#linux) below.
- Aktar for Linux is new (since 0.15.0). Problems and distro reports are
  welcome in [issues](https://github.com/getaktar/desktop/issues).

Tested on:

| Distribution | Desktop | Session | Tray and panel | Capture | Upload and paste |
|---|---|---|---|---|---|
| Ubuntu 26.04 | GNOME 50 | Wayland | yes | screenshot portal | ydotool |
| Ubuntu 26.04 | KDE Plasma 6.6 | Wayland | yes | screenshot portal | wtype (Plasma asks once for "Remote Control") |
| Ubuntu 26.04 | KDE Plasma 6.6 | X11 | yes | screenshot portal, Spectacle | xdotool |
| Fedora 44 | GNOME | Wayland | with the AppIndicator extension | screenshot portal | ydotool |

Other desktops with a tray (Cinnamon, XFCE) should work the same way but
haven't been tried yet.

## Features

- Lives in the notification area: click the icon for the upload panel,
  right-click for the menu
- Drag & drop, clipboard paste (files copied in File Explorer, images like
  screenshots, text saved as a .txt, .md or .json file, or the file a copied
  link points to), or file picker to upload
- Global "paste & upload" shortcut (default `Ctrl+Shift+Alt+U`), customizable,
  plus optional ones to upload and paste the link where you're typing, to
  capture the screen with Windows' snipping bar, and to undo the last upload
- The link is copied as soon as Aktar knows where the file goes, before the
  upload finishes; uploads made offline wait for the connection, and go on
  after a restart to the same link
- Aktar's own capture: freeze every display, pick an area (with a
  magnifier, color copy and a ruler), a window or the whole screen, then
  upload, edit, copy, save or pin it; repeat the last area with R and set
  a capture delay
- A capture editor with arrows, lines, shapes, pen, text, highlighter,
  numbered steps, blur and pixelate (the original pixels never reach the
  export), crop, stamps and a backdrop (solid, gradient or blurred edges,
  padding, rounded corners, shadow, aspect ratio); captures stay on this
  PC for Edit Again, which replaces the uploaded file at the same link
- Pins (always-on-top copies of a capture) and a quick access card after
  each capture, with Recent Captures in the tray menu and the panel
- Undo for 10 seconds after an upload: the file and its short link are
  deleted and the clipboard is put back
- Bring your own storage: Amazon S3, Cloudflare R2, Backblaze B2,
  DigitalOcean Spaces, MinIO, or any other S3-compatible endpoint
- Multiple destinations, switchable per upload; each can claim kinds of
  files and extensions ("Use for"), so screenshots, builds and documents
  go to their own destination on their own, and can have its own shortcut
- Replace a file in place from History or the bucket view: same key, same
  link, with an optional one-minute cache time and Cloudflare cache purge
  so the new version shows up right away
- Webhooks and scripts after each upload to a destination ("After Upload")
- Upload history with search, thumbnails (photos, videos, PDFs, documents),
  and previews (images, PDFs, text, Markdown, video and audio playback)
- Thumbnails per destination: off, on this PC, or also in the bucket so
  other devices can show them
- Copy the link as a plain URL, Markdown, HTML, or a custom template
- Delete the remote file straight from the history view
- Browse each bucket folder by folder, including files uploaded elsewhere:
  search the whole bucket, preview, copy links or temporary links, upload
  into a folder, create folders, rename, move, and delete
- Watched folders: files that land in a folder you pick (or Windows'
  Screenshots folder) upload on their own, with that folder's destination,
  path, link, filters, and what happens to the original; webhooks and
  scripts can run after each upload
- `aktar://` links and the same local API as the Mac app, for the Raycast
  extension (opt-in, see Settings > Integrations)
- Launch at sign-in, automatic updates, light and dark mode
- In English, Turkish, German, French, Spanish, Brazilian Portuguese,
  Japanese, Simplified and Traditional Chinese, Korean, Italian, Dutch, Polish,
  Russian, Ukrainian, Indonesian, and Vietnamese

## Privacy & security

Your storage credentials are kept in Windows Credential Manager and never
leave your PC except in direct requests to the S3-compatible endpoint you
configure. Aktar has no backend, no telemetry, and no account system. A
link you copy and upload is downloaded straight from where it points (no
cookies are sent). Uploads whose link was copied before they finished keep
a copy of the file in Aktar's Local AppData folder until they're done. The
only other request it makes is the update check, which downloads
`latest.json` from this repository's latest GitHub release and sends no
information about you or your PC; you can turn it off in Settings. Every
update is verified against a public key built into the app before it's
installed. A watched folder's or destination's webhooks only send upload details to
the URLs you add to it, and the optional Cloudflare token (Zone > Cache
Purge only) is kept in Credential Manager with the destination's keys and
only sent to Cloudflare's API to clear a replaced file's link.

If you turn on Settings > Integrations > Allow local connections (off by
default, and what the Raycast extension uses), Aktar also listens on
`127.0.0.1` for requests carrying a random token that is kept in Credential
Manager. It never accepts connections from other machines or from web pages.
See [SECURITY.md](SECURITY.md) for the disclosure policy.

## Automation

The command line and the local API are Aktar's automation surface on
Windows. Turn on Settings > Integrations > Allow local connections, copy the
token, and install the CLI (`npm install -g @getaktar/cli`, then
`aktar login`), or call the API on `http://127.0.0.1:47913/v1/` with
`Authorization: Bearer <token>`:

| Request | What it does |
|---|---|
| `POST /v1/uploads?filename=` | Uploads the request body. Without `destinationId`, it goes where the file's kind or extension says ("Use for"), else to the default destination |
| `POST /v1/uploads/clipboard` | Uploads the clipboard, routed the same way |
| `POST /v1/uploads/{id}/replace?filename=` | Replaces an upload's file in place; the link stays |
| `PUT /v1/destinations/{id}/objects?key=&filename=` | Replaces the file at a key in the bucket |
| `GET /v1/uploads`, `GET /v1/destinations` | History and destinations (with `useFor`, `shortCache`, `hasCloudflarePurge`, `hooks`) |
| `GET /v1/hello?nonce=` | The one request without the token: `{"app":"Aktar","proof":...}`, where `proof` is the lowercase hex HMAC-SHA256 of `aktar-hello-v1:<nonce>` keyed with the token. `nonce` is 16 to 128 of `A-Z a-z 0-9 _ -` |

Every upload reply has the links in all copy formats (`formats.url`,
`formats.markdown`...).

A client should call `/v1/hello` with a fresh random nonce and compare the
proof before it sends the token to the port for the first time, so another
program that took the port can't collect the token. The CLI and the Raycast
extension do this, and need Aktar for Windows 0.11.0 or later.

**Power Automate Desktop**: add a *Run PowerShell script* action, for
example to upload every PDF in a folder and collect the links:

```powershell
Get-ChildItem "$env:USERPROFILE\Documents\Invoices\*.pdf" | ForEach-Object {
  aktar upload $_.FullName --json | ConvertFrom-Json | Select-Object -ExpandProperty url
}
```

**Task Scheduler**: a task that runs `powershell.exe` with
`-NoProfile -Command "aktar upload C:\Reports\daily.csv"` uploads the day's
report on a schedule; replacing it in place keeps one link that always shows
the latest version:

```powershell
$token = "<token from Settings > Integrations>"
$headers = @{ Authorization = "Bearer $token" }
Invoke-RestMethod -Method Put -Headers $headers -InFile C:\Reports\daily.csv `
  -Uri "http://127.0.0.1:47913/v1/destinations/<destination ID>/objects?key=reports/daily.csv"
```

## Requirements

- Windows 10 (1809 or later) or Windows 11, x64
- Microsoft Edge WebView2 (built into Windows 11; the installer adds it on
  Windows 10 if it's missing)
- Or Linux x86_64 with a desktop that has a system tray (GNOME with the
  AppIndicator extension, KDE Plasma, Cinnamon, XFCE), on X11 or Wayland

## Building

Aktar for Windows is a [Tauri 2](https://tauri.app) app: the core (uploads,
storage, credentials, history, the local API) is Rust in `src-tauri/`, and
the windows are React with [Fluent UI](https://react.fluentui.dev) in `src/`.

You need [Rust](https://rustup.rs), [Node.js](https://nodejs.org) 22 or
later, and [pnpm](https://pnpm.io). On Windows, also the "Desktop
development with C++" workload from the Visual Studio Build Tools, plus
[CMake](https://cmake.org) and [LLVM](https://llvm.org) (libclang) on PATH
for the local transcripts' whisper.cpp (`winget install Kitware.CMake`,
`winget install LLVM.LLVM`), or build with `--no-default-features` to leave
them out.

```powershell
pnpm install
pnpm tauri dev           # run the app
pwsh scripts/build.ps1   # build the installer into src-tauri/target/release/bundle/nsis
```

Build anything you'll share with `scripts/build.ps1` rather than a plain
`pnpm tauri build`: Rust embeds source paths in the binary, and the script
maps your home folder out of them, then checks that `aktar.exe` doesn't
contain your user name.

### Linux

The same code builds for Linux (x86_64) as a .deb, an .rpm and an AppImage. The
Linux-only parts (the screenshot portal, key presses for upload and paste,
the light/dark setting, file manager menus) are in `src-tauri/src/linux`.

```bash
sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev \
  libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev \
  libdbus-1-dev cmake libclang-dev libgstreamer1.0-dev \
  libgstreamer-plugins-base1.0-dev
pnpm install
scripts/build_linux.sh   # .deb, .rpm and AppImage into src-tauri/target/release/bundle
```

At run time Aktar needs xdg-desktop-portal (for Capture) and a Secret
Service (GNOME Keyring or KWallet) for its keys. Upload and paste needs
xdotool on X11, and wtype or ydotool on Wayland. On GNOME the tray icon
needs the AppIndicator extension, which Ubuntu ships (on Fedora:
`sudo dnf install gnome-shell-extension-appindicator`, then log in again).
Screen recording goes through GStreamer: an H.264 encoder for MP4
(`gstreamer1.0-plugins-ugly` on Debian and Ubuntu, `gstreamer1-plugin-openh264`
on Fedora; without one recordings are WebM), an AAC encoder for the sound
(`gstreamer1.0-libav`), and `gstreamer1.0-pipewire` on Wayland. The .deb and
.rpm depend on them; AppImage users install them themselves.
Without it Aktar still runs: opening it from the app grid shows the panel.

- GNOME's Wayland session has no virtual keyboard for wtype, so upload
  and paste goes through ydotool there: its daemon (`systemctl --user
  enable --now ydotool`) needs access to `/dev/uinput`, which means being
  in the `input` group (`sudo usermod -aG input $USER`, then log in
  again). ydotool presses keys by position, so on layouts where V isn't
  where it is on QWERTY (Dvorak) the paste can come out as another key.
- On KDE Plasma (Wayland) wtype is used, and the first paste makes Plasma
  ask whether to allow controlling input devices ("Remote Control").
- Upload and paste presses Ctrl+V, which terminals take as a literal
  character (they paste with Ctrl+Shift+V).
- With automatic login the login keyring stays locked, and the first
  upload asks for the login password to unlock it.
- Wayland doesn't let apps have global shortcuts. Settings shows the
  commands to bind to system shortcuts instead: `aktar --upload-clipboard`,
  `--upload-and-paste`, `--rename`, `--capture`, `--capture-and-paste`,
  `--undo` and `--panel`.

### Microsoft Store package

The Store gets an MSIX of the same `aktar.exe`. Inside the package, Aktar
leaves updates to the Store, uses the package's startup task for "Launch at
login", and shows notifications under the package's identity.

```powershell
pwsh scripts/pack_msix.ps1 -Build            # unsigned, for Partner Center
pwsh scripts/pack_msix.ps1 -SignForTesting   # test-signed, to install locally
```

The package lands in `src-tauri/target/msix`. The manifest is
`packaging/msix/AppxManifest.xml`; the identity it's built with (from
Partner Center > Product identity) is in `packaging/msix/identity.json`,
and the logos come from `scripts/make_msix_assets.py`.

The UI can also be worked on in a regular browser on any OS, against a
fake backend with sample data:

```bash
pnpm dev:mock       # then open http://localhost:1420/#/library
```

Routes are `#/panel`, `#/library`, `#/settings`, `#/onboarding`, and
`#/update`; add `?lang=tr` (or any other language code) before the `#` to
preview a translation.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and our [Code of Conduct](CODE_OF_CONDUCT.md).
Changes are tracked in [CHANGELOG.md](CHANGELOG.md).

## License

[MIT](LICENSE)

The Inter font used for text watermarks is under the SIL Open Font License 1.1: see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Other platforms

macOS, iOS, and Android clients: see the
[getaktar organization](https://github.com/getaktar).
