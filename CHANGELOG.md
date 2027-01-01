# Changelog

All notable changes to Aktar for Windows are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.32.2] - 2027-01-01

### Changed

- Small files don't wait for big ones: while three large uploads are going, a
  screenshot or another small file you upload starts right away. Up to six
  small files go up at once to R2, S3 and other S3-compatible storage.
- A new file starts uploading at once instead of being read through first to
  see if it was uploaded before.
- Scrolling and selecting in the Library, previews, searching a large bucket
  and the video trim editor are smoother with many files.
- Edits to tags, notes and destinations no longer hold up the windows or the
  shortcuts while they're saved.
- Deleting many files is faster on storage that deletes one file at a time,
  such as WebDAV and SFTP.
- History Sync reads another device's changes a few files at a time, and skips
  comparing the whole history when nothing changed.

### Fixed

- Two files with the same name uploaded at the same moment could get the same
  link; the second one is numbered now.

## [0.32.1] - 2026-12-29

### Changed

- The Library, search, watched folders and history sync are faster with a
  history of thousands of uploads.
- A folder of photos or videos uploaded as a ZIP is packed without trying to
  compress them again, which only took time.
- SFTP transfers are up to three times faster on connections with some delay.
- WebDAV uploads no longer ask for folders that are known to be there.
- The Library, the panel and the bucket browser stay quick with thousands of
  files and long upload queues: selecting, clicking and progress no longer
  hold them up. Large text files open sooner.
- The capture editor stays smooth on 4K and 5K screenshots, also with blur and
  backdrops, and screenshots are saved about three times faster.
- A capture started with its shortcut opens a quarter of a second sooner.
- GIFs are made up to three times faster. The trim editor needs far less
  memory for long recordings.
- Deleting many files in Clean Up is faster.
- Share pages: Download All fetches several files at a time, and the waveform
  is drawn for audio of up to 5 minutes and 20 MB.

### Fixed

- The message shown when the capture tool isn't installed points to where the
  setting is now: Settings > Screenshots.

## [0.32.0] - 2026-12-27

### Added

- New Note (the panel's More menu): write Markdown with a live preview, or
  plain text, and share it as a page. The draft is kept, and sharing it
  again updates the page at the same link.
- An HTML file's share page shows it as a page instead of as its source: a
  report from an AI agent, say, opens in the browser. It runs in a sandbox,
  cut off from your bucket's other files; Source shows the code. Scripts and
  styles have to be in the file itself.

### Changed

- Estimated costs in Statistics use Cloudflare R2's price from January 1,
  2027 ($0.0185 per GB-month). Subscriptions from before that pay $0.015
  until March 15, 2027.

### Fixed

- A watched folder that deletes uploads with their files asks about a large
  deletion also when it takes more than a moment: files deleted one after
  another within a minute count as one. They could be deleted from the bucket
  without asking.
- SFTP and SCP: about 1 in 256 ECDSA keys was refused with "The private key
  can't be read."

## [0.31.1] - 2026-12-26

### Fixed

- Deleting one file of a group for good from the Trash no longer deletes the
  gallery page the group's other files share. It goes with the last of them.
- Edit Gallery lists every upload on the page, also earlier uploads that a group
  sent from a Mac reused. They were missing, and saving took them off the page.
  When the page can't be read, the editor says so instead of opening without
  them.

## [0.31.0] - 2026-12-25

### Changed

- Deleting an upload takes it off the gallery pages that show it. The page is
  written again at the same link, so no tile is left that fails to load, and
  restoring the file from the trash puts it back in its place. This covers
  galleries of files uploaded together and ones made with Share as Gallery,
  also while their link is closed, and files deleted by Undo, Delete After,
  a watched folder, the bucket browser and the local API. A shared gallery
  whose last file is deleted says that its link is closed, and opens again
  when a file is restored.
- A gallery page with one file left shows that file's name instead of
  "1 files".

### Fixed

- A file deleted while the rest of its group was still uploading, or while a
  gallery page with it was being written, no longer ends up on that page. Undo
  at that moment takes the page back too, and no longer copies its dead link.
- When files uploaded together finished at the same moment, one of them could
  be missing from the gallery page and its link copied on its own.
- Edit Gallery keeps a step guide's captions when the destination's links have
  changed since the guide was made. If the page can't be read, saving now stops
  with an error and the page stays as it was, instead of losing the guide's
  title, step numbers and captions.
- Edit Gallery no longer opens a link again that was closed on another device.
- A shared gallery named through the local API, or emptied in Edit Gallery,
  keeps its name in the Library.
- Galleries made with Share as Gallery go along with Move and Keep Links:
  Edit Gallery and Close Link change the page on the new destination.
- Closing a page's link twice in quick succession no longer loses the page,
  so Reopen Link brings it back.

## [0.30.1] - 2026-12-23

### Fixed

- The Library stays quick with a long history: it opens with the newest
  uploads and adds the rest as you scroll, and an upload in progress no
  longer updates every row several times a second.
- A PDF's preview no longer takes the keyboard: the arrow keys go on past it
  in the Library, and typing stays in the search box.

## [0.30.0] - 2026-12-22

### Added

- pCloud as a destination. Sign in with pCloud opens pCloud's own page in
  the browser and comes back to Aktar with the account; no password or app
  key is typed or stored by Aktar, only pCloud's access token. Uploads go to
  a folder (`/Aktar` by default, made when missing), and each upload gets a
  pCloud public link: a page with a download button. Accounts in pCloud's
  Europe region are picked up from the sign-in.

### Fixed

- pCloud: Test Connection and uploads no longer fail with "File or folder
  not found. (2055)" when the file isn't there yet; pCloud answers that way
  now instead of the codes its documentation lists.

## [0.29.0] - 2026-12-20

### Changed

- Settings is laid out like Windows Settings. Destinations sits on top as a
  card with the default destination's name, and the other pages are in
  groups: Capturing (Screenshots, Screen Recording, Keyboard shortcuts),
  Sharing (Uploads & Links, Watched Folders), Your Data (Library, Sync,
  Privacy & Security) and App (General, Integrations, About).
- Each page shows its most used settings, and rows with an arrow open
  inner pages for the rest: Capture Options, Copy Text from Screen, Read QR
  Code and Step-by-Step Guides under Screenshots; Video, GIF and Webcam and
  Effects under Screen Recording. The page name above an inner page goes
  back.
- General is short now: language, Launch at login, Keep the panel ready and
  Updates. The two update settings are one choice: Install Automatically,
  Only Check or Off.
- Output and the upload settings are one page, Uploads & Links. Search
  Text in Images, Transcripts, Thumbnails and the Library's default view
  are on Library. The sensitive info check and VirusTotal are on Privacy &
  Security. Every shortcut is on Keyboard shortcuts.

### Added

- A search field on top of the Settings sidebar finds the page a setting
  is on.

## [0.28.0] - 2026-12-20

### Changed

- Aktar uses much less memory while it waits in the tray: about 38 MB
  instead of about 185 MB on Windows, and about 115 MB instead of about
  325 MB on Linux.
- The tray panel is made when it's needed and let go 5 minutes after it's
  hidden. On Windows it starts getting ready as soon as the pointer rests on
  the tray icon.
- Settings and the other windows open straight in the app's language, with
  no English flash first.
- On Linux the panel opens faster.

### Added

- Settings > General > Keep the Panel Ready (off by default): the panel
  opens instantly, at the cost of keeping it in memory the whole time.

## [0.27.0] - 2026-12-19

### Added

- Google Cloud Storage in the S3 Service list (Other S3-Compatible): the
  XML API endpoint with HMAC keys, path-style addressing, region `auto`.
  Lifecycle rules (Delete after) aren't offered: GCS's XML API wants its
  own lifecycle format.
- After Upload webhooks to Slack and Discord post a readable message
  (`<file name>: <link>`, the short link when there is one) instead of the
  JSON payload. Recognised by address, like a file request's notify URL.

## [0.26.0] - 2026-12-18

### Added

- Aktar Edge: an optional, open-source Cloudflare Worker
  ([getaktar/edge](https://github.com/getaktar/edge), MIT) that Aktar sets
  up in your own Cloudflare account, in front of your bucket. Set Up Aktar
  Edge… is in a destination's Advanced tab (every S3-compatible destination
  shows the section, and says why when Edge can't be set up there), and the
  Cloudflare R2 setup has Also set up Aktar Edge. You paste one API token
  from a link that fills in its permissions; Aktar creates a D1 database,
  uploads the Worker, puts it on your bucket's own domain (every link is
  counted) or on a workers.dev address, and adds Turnstile for comments.
  The token isn't stored; the edge key is kept in Credential Manager or the
  Secret Service. Update Edge…, Remove Edge… and Forget Edge are in the
  same section.
- Views and downloads in an upload's details, with link previews and
  crawlers counted apart as bots.
- Notifications for a first view, a reached download limit and a new
  comment, read at launch and every 15 minutes. Also send to forwards them
  to ntfy or a webhook, even while Aktar is closed.
- Download limits: Upload with a Download Limit… in the panel and the tray
  asks for 1 to 100 downloads, then the files; 1 makes a one-time link.
  After the last download the link answers 404 and the file is deleted.
  Limited Link… in the Library makes a limited copy of an earlier upload.
  An upload's Edge links list every limited and long link with the
  downloads left or the end date, with Copy and Close.
- Private links longer than 7 days: Valid for 30 Days, Valid for 1 Year and
  Until a Date… in Copy Temporary Link, and 30 days or 1 year as a
  destination's link. Close ends any of them early.
- Comments and reactions on share pages, off until you turn them on for one
  page in the Library or for every new page in the Edge section, with the
  reaction counts and each comment's Delete in the details.
- Move and Keep Links…: moves a destination with Edge on your own domain to
  another S3-compatible service while its links keep working, with Stop
  Reading the Old Bucket when you're done. A finished move makes the target
  the default destination when the source was.
- Import from Another Service… in Settings > Destinations: Zipline,
  chibisafe (v6 and v7) or XBackBone files uploaded to any destination with
  their names and dates. With Edge on the target the old links redirect to
  the new ones; without it, Export Redirect Map… saves redirects.csv,
  _redirects or redirects.nginx.conf. Importing the same address again
  skips what's already there.
- The local API's comments endpoints (GET, PUT and DELETE
  /v1/uploads/{id}/comments) for the aktar CLI.

### Changed

- A limited upload never goes to the Trash: deleting it deletes it for
  good, closes its limit and says so first. It never gets a temporary link,
  a share page or a gallery either.
- Deleting an upload for good, from the Library, the Trash, the bucket
  browser, Bucket Cleanup, the local API, a watched folder or a mirror, has
  the Worker forget its counts and comments. These clean-ups are saved and
  retried at launch when the Worker or the bucket can't be reached.
- A link known to be used up shows Used up instead of Copy, also after a
  restart, and bulk copies and ZIP downloads leave it out.
- Opening an upload in the Library no longer counts as a view.
- Turkish: "bağlantı" instead of "link", the informal "sen" throughout, and
  typographic apostrophes.

### Fixed

- The Trash showed the trash folder's UTC day instead of the local day a
  file was deleted.
- On Linux, reopening Aktar could leave the local API down for a minute.
- An R2 refusal without an error code (a malformed Access Key ID) now says
  to check the keys.
- Destination form footer buttons keep their labels on one line.
- Singular texts such as "Copied 1 temporary link." read in the singular.

## [0.25.0] - 2026-12-13

### Changed

- A new look across the app: new colors and status colors, a darker link
  color in dark mode, and on Linux the system font with Breeze corners and
  type sizes.
- The panel has a new destination card, drop zone tiles, status strips and
  rows; Recent Captures tiles use the platform's thumbnail corners.
- A new welcome screen with Connect Storage, import and the guided
  Cloudflare R2 setup. Connect Storage and Add Destination open a provider
  grid (R2 quick setup, S3-compatible, other protocols), and the R2 setup
  has four steps with a bucket list.
- The destination form has an Essentials tab and an Advanced tab with a
  section sidebar that marks changed sections, sign-in and public link
  headings, uploader import and JSON editing, a capability grid for Test
  Connection and an import summary.
- Settings has nine pages: Recording and Capture tools have their own.
  Destinations show provider tiles and a Default badge, and a Use For
  summary moves a kind of file to a destination. Output picks the format
  with tabs, inserts template variables and shows a live preview.
- The Library has a view menu with 12 layouts, and at the smallest window
  its toolbar drops labels from the right and inspectors move under their
  view. Linux gets a Breeze menu button for View.
- Redesigned windows and dialogs: update window, trim editor, quick
  access, pin, sensitive info review with blur per item, recording bar,
  capture overlay (Area, Window and Screen switch in the toolbar), editor
  (color and stroke width in a strip under the tools), Request Files, Share
  Text Once, gallery tiles, statistics per day, bucket details, Broken
  Links (with Ignore), Clean Up filters, Check Bucket, QR share, watched
  folders and the Wayland shortcuts page with CLI flags.
- Copy Text from Screen and Read QR Code show their result in a corner
  card with a preview, a format switch for text, and Open Link and Copy
  for codes. The card doesn't take the focus.
- Search help is grouped cards with term chips that add a filter or a date
  to the search.
- Transcripts play the file next to their lines: click a time to jump
  there, edit lines and save them back, and export as VTT, SRT or text with
  the edits.
- Merge Images shows a live preview with the combined size.
- File Explorer menu items and the Linux file manager actions for Upload
  and Watch with Aktar have descriptions.
- Reduce motion is respected, picker labels are shorter, long file names
  are cut in the middle, and tile labels shrink to fit.
- The share page template follows the new design.

### Added

- Library Board: drag a file to another destination's column to copy it
  there. The Storage map can move old files to another destination.
- Board copies and Storage map moves show their progress: the file being
  read back is dimmed in its column and shows in the target column with a
  bar and Copying..., or Copying 2 of 3... / Moving 2 of 3... for more than
  one file, then its upload's own progress until it's done. The Storage
  map's Free up card shows the bar and count while a move runs.

### Fixed

- Dialogs have their own widths again: Show Transcript, Combine, Clean Up,
  the Access Log and the zoom view were stuck at 600 px, and narrow ones
  (QR code, names, imports) grew to it.
- Dialog subtitles sit on their own line under the title, transcript lines
  take the height of their text, and the version in Settings lines up with
  the page names.
- Storage map: blocks stay inside the map, blocks too small for a label
  drop it instead of showing cut letters, and long destination names end
  in an ellipsis in the legend and wrap in the side panel title.
- Broken Links rows cut file names in the middle and keep their action
  buttons whole; a middle-cut name keeps its spaces.
- Retry next to a failed upload stays on one line in a narrow Library
  column.
- Long text no longer overflows its ellipsis, and the panel's destination
  tile has the right size.

## [0.24.1] - 2026-12-13

### Fixed

- Turning on Allow local connections no longer opens the Access Log by
  itself, and Done and Esc close it again
  ([#3](https://github.com/getaktar/desktop/issues/3)).

## [0.24.0] - 2026-12-11

### Added

- Widgets on the Windows 11 Widgets Board (the Mac repo's
  docs/checks-and-extras.md, part 6), in the Microsoft Store version:
  Recent Uploads (small: the last one, medium: 4, large: 8; click a row to
  copy its link, click the thumbnail to open it in the Library), Quick
  Upload (Paste and Upload, Capture, Record Screen) and Storage (files and
  bytes uploaded this month per destination with the estimated monthly
  cost). They're drawn from a snapshot Aktar writes into the package's
  folder after every change, never from the network; their buttons reach
  Aktar through `aktar://widget/...` links with a token only the package
  can read. The package now depends on the Windows App Runtime (Windows
  App SDK 2.x), which the Store installs when it's missing. The exe
  install has no widgets: a widget provider needs the package.
- Screen recording (the Mac repo's docs/screen-recording.md): Record
  Screen from the tray, the panel, a shortcut or V in the capture overlay
  records an area, a window (Windows; X11 records its frame) or a whole
  display to a fragmented MP4 in the captures folder, with system audio
  and a microphone mixed into one track, the cursor, Pause, Restart and
  Cancel in the tray and a control bar, and Settings > Screen Recording.
  Windows records through Graphics Capture and Media Foundation, Linux
  through GStreamer (the ScreenCast portal on Wayland; WebM without an
  H.264 encoder). `--record` starts or stops it from the command line.
- Upload while recording: with "Copy the link right away" and an S3
  destination, the recording goes up in 8 MiB parts while it's made, so
  its link is ready at Stop.
- Video and Audio per destination: videos become MP4 (H.264), AIFF and
  CAF become WAV, before the upload; on a failure the original goes up.
- Local API: POST /v1/captures, POST /v1/recordings,
  POST /v1/recordings/current/stop, GET /v1/recordings/current,
  POST /v1/text-recognition (read-only tokens too), POST /v1/galleries,
  POST /v1/uploads/{id}/share-page, POST /v1/file-requests,
  GET /v1/stats.
- Trim editor for recordings (the Mac repo's docs/recording-tools.md,
  part 3): Edit on a recording in Recent Captures and the quick access
  card, Edit Again in the Library and "After a capture: Open the editor"
  open it. Trim the ends, cut and restore ranges, mute the whole video or
  a range, 0.5x to 2x speed with the pitch kept, undo and redo; Upload,
  Save and Replace, Save As, Copy and Export as GIF. The edits are kept
  next to the capture (edits.json), the recording itself never changes.
- GIFs (part 1): Settings > Screen Recording > Format: Video (MP4) / GIF
  (also in the overlay's Options) makes a recording into a GIF, Convert
  to GIF on a recording in Recent Captures, the quick access card, the
  trim editor and the Library's upload menu makes one as a new upload,
  with Frame rate, Width, Quality and Loop options. "Making GIF... 40%"
  shows in the panel; Cancel stops it. GIFs over a minute ask first, and
  a GIF stops at 100 MB. Encoded by the new shared crates/gif-core.
- Webcam bubble, clicks, cursor highlight and keystrokes in recordings
  (part 2), all off by default, in Settings > Screen Recording and the
  overlay's Options. Keystrokes are only read while a recording runs,
  after you turn them on (Windows explains it once first). Clicks, the
  cursor and keys aren't available on Wayland.
- Local API: POST /v1/recordings takes "format": "gif" and "webcam",
  "clicks" and "keys"; POST /v1/uploads/{id}/gif makes a video upload
  into a GIF.
- Sensitive info in PDFs, text files and ZIPs (the Mac repo's
  docs/checks-and-extras.md, part 1): before an upload, a PDF's text (up
  to 200 pages) and its document info (author names), any text file up to
  1 MB whatever its extension, and the files in a ZIP or a folder that
  goes up as a ZIP are checked like images are, with secret files (.env,
  id_rsa, credentials.json...) found by name. "report.pdf has 1 API key on
  page 3." with Upload Anyway or Cancel; for a folder, Leave Out These
  Files makes the ZIP without them.
- Check Bucket (part 3): in an S3 destination's form, and offered once
  after the first good Test Connection of a new one. Read-only requests
  with the destination's keys plus one anonymous listing: public listing,
  public write in the bucket policy, CORS rules any website can write
  through, a rule for unfinished multipart uploads (Add Rule adds one,
  keeping the other rules), the Delete after rules (Set Up Rules),
  versioning without expiring old versions, r2.dev links, Amazon S3
  download costs, default encryption and object lock. Local API:
  GET /v1/destinations/{id}/check.
- Link health (part 2): once a day while Aktar runs, the shared links of
  the last 90 days (at most 300) get one request each; links that stopped
  working (not found, forbidden, server errors three runs in a row,
  certificate problems, a short link that no longer redirects to the
  file) get a red mark in the Library, a Broken Links list with Re-upload,
  Copy New Link and Remove from History, and one notification per run.
  Check Links Now runs it right away; Settings > General > Check shared
  links daily turns it off.
- Image editor (part 4): Border (1 to 40 px, color, inside or outside,
  corner radius) and Shadow without a backdrop; Split into a grid or
  along guides you drag, the parts uploaded as one gallery or saved as
  files; Combine 2 to 20 images (Recent Captures, the Library, or images
  dropped on the editor) side by side, stacked or in a grid with a gap,
  background and alignment, opened in the editor with each image as a
  layer you can move.

## [0.23.0] - 2026-12-09

### Added

- Step capture (AKT-61): Start Steps from the tray, the panel, the
  overlay's Steps button or a shortcut (Settings > Shortcuts > Start or
  finish steps). Every Aktar capture is then added as a step (Add to Steps,
  Enter) to a floating list with thumbnails, a one-line caption, Edit,
  Move Up / Down or drag, Delete and Discard. Finish asks for the guide's
  title and uploads one gallery page with the steps numbered and their
  captions under them (`files[].note`, `"steps": true`, `title`); Copy as
  Markdown copies `# title`, the page link and a `## 1. caption` +
  image per step. A destination without share pages copies the links (or
  the Markdown) instead, and says so.
- Local transcripts (AKT-69): "Transcribe videos on this device"
  (Settings > General, off by default) downloads whisper.cpp's base model
  (148 MB, from the whisper.cpp repository on Hugging Face, checked
  against a pinned SHA-256) and makes WebVTT captions for video and audio
  uploads on this PC (at most 2 hours, one at a time, low priority). The
  `.vtt` goes next to the file, the share page shows the captions, and
  Library search finds what was said. Library: Show Transcript (Copy,
  Save As… .vtt or .txt), Transcribe, Remove Captions. The captions follow
  their file on delete, trash, restore, Move to Folder and Replace File.
  Audio is read with Symphonia, or ffmpeg on PATH for the rest (Opus).
  Needs a CPU with AVX2 (Haswell or later). History Sync carries
  `transcriptKey` and `transcriptLang`.

- "Check for sensitive info before uploading" (Settings > Capture, on by
  default; the Mac app's docs/capture-editor.md, AKT-57): before an upload,
  images (with Windows' text recognition or Tesseract) and text files up
  to 1 MB, clipboard text included, are looked through on this PC for API
  keys and tokens (AWS, GitHub, Slack, Stripe, Google, OpenAI and
  Anthropic style), JWTs, private keys, email addresses, card numbers
  (Luhn), IBANs (mod-97) and phone numbers. A prompt says what was found:
  Blur and Upload (pixelate layers over what was found, kept in the
  capture's document), Review in Editor, Upload As Is or Cancel; for text
  Mask and Upload. Watched folders and the local API don't wait: their
  notification says what was found. The check gives up after 3 seconds.
  Checked against the shared docs/sensitive-info-vectors.json.
- Scrolling capture (AKT-56): S on an area in the overlay, its toolbar
  button or the tray's Scrolling Capture. The area is captured every
  100 ms while you scroll, or with Auto-scroll (SendInput on Windows,
  XTEST on X11), vertically or horizontally, with sticky headers kept
  once, a live preview, Done (Enter) or Cancel (Esc), up to 30,000 px.
  Not on Wayland. The stitching is checked against the shared
  docs/scrolling-capture-vectors.json.
- Aktar's own capture (the Mac app's docs/capture-editor.md, AKT-53 to
  55 and 58 to 60), now "Capture with" Aktar on new installs; an existing
  install keeps its tool (it has no `captureTool` in settings.json yet, so
  it reads as the system tool, and with no settings.json at all a
  destinations.json means an existing install). Every display is frozen
  in a full-screen overlay: drag an area (Space moves it, Shift squares
  it, arrows nudge by 1 px or 10 px with Shift), click a window (not on
  Wayland), F or Enter for the whole display, R for the last area. The
  magnifier shows the pixel position and color, C copies the color, M
  measures. The toolbar under the area has Upload, Edit, Copy, Save… and
  Pin; "After a capture" picks what Enter does (upload, the quick access
  card or the editor). Capture delay 3, 5 or 10 seconds with a countdown.
  Windows grabs with GDI, Linux with X11 or the screenshot portal (without
  asking) on Wayland, falling back to the portal's dialog.
- Captures are kept in the app's local data folder (Captures/<id>: the
  original, the editor's document.json, the rendered image and a
  thumbnail) for "Keep captures for" 7, 30 (default) or 90 days or
  forever, counted from the last change; a starred upload keeps its
  capture. Uploads remember their capture (`captureId` in history and in
  History Sync), and Library > Edit Again opens it in the editor, where
  Save and Replace replaces the uploaded file at the same link.
- The capture editor: select, arrow, line, rectangle, ellipse, pen, text,
  highlighter, numbered steps (renumbered after a delete), blur and
  pixelate (computed from the pixels, so the export never holds the
  original ones), crop and stamps, with colors, widths, fill, font size
  and a text box; unlimited undo and redo, zoom and pan; a backdrop
  (solid, gradient, blurred edges; padding, corner radius, shadow, aspect
  ratio) applied at export. Upload or Save and Replace, Copy, Save As
  (PNG, JPEG), Pin and Cancel, which asks when there are changes. The
  document format is checked against the shared vectors
  (docs/capture-editor-vectors.json, `pnpm test` and `cargo test`).
- Pins: a capture in an always-on-top window. Drag to move, scroll to
  scale, Alt+scroll for opacity, double-click to edit, Esc or the close
  button, right-click for Copy, Upload, Edit, Save As… and Close.
- The quick access card in the bottom-left corner of the screen with the
  pointer: Upload or Copy Link, Copy, Edit, Pin, Save…, drag the image out
  into another app, up to 4 stacked, hidden after 6 seconds unless the
  pointer is on it. Recent Captures (the 20 newest) in the tray menu and
  the panel.
- Copy Text from Screen can copy Markdown (tables stay tables) or JSON
  (every piece of text with its place in the picture): Settings > General,
  Copy text as. Plain text stays the default. Windows reads each word's
  place from its OCR, Linux from Tesseract's TSV output; both are checked
  against the Mac app's shared cases (src-tauri/src/text_format.rs).
- Page Look per destination (Settings > Destinations, Page Look): a theme
  (Light, Dark, Paper, Mono, Night, Ocean), an accent colour, a name, a
  logo, a footer, an icon and Hide "Shared with Aktar". Every page Aktar
  writes for the destination from then on carries it (`theme` and `brand`
  in the page data), and it travels with the destination's QR transfer.
- Share Text Once: the panel's new button or the tray's Share Text Once…
  encrypts a message on this device and copies a link that opens it once.
  After it's shown, the page deletes the message and itself with presigned
  DELETE links (`burn.delete`); the link also stops working after 1 hour,
  1 day or 7 days. History shows it as Share Once. The file request CORS
  rule now allows PUT and DELETE, and a PUT-only rule is rewritten.
- Edit Gallery… in the Library (Galleries and any upload of a gallery made
  at upload): reorder by dragging or Move Up/Down, remove, add other
  uploads of the same destination and set the cover. Saving writes the
  page again at the same link; with no files left the link closes.
- Checking received files: when a request asks for file types, a file
  whose content doesn't match its extension (PNG, JPEG, GIF, WebP, PDF,
  ZIP and Office, HEIC, MP4, MOV, MP3, WAV) is refused and deleted. Settings
  > General > Requests can also look each file's SHA-256 up on VirusTotal
  (API key in the credential store) and delete flagged ones. The
  notification says how many files were refused and why.
- Sensitive info check, from device QA: labelled secrets
  (`AWS_SECRET_ACCESS_KEY=...`, `DB_PASSWORD=...`, `"client_secret": ...`)
  are found, only the value counts; text read from an image has a label's
  spaces joined first (`AWS SECRET ACCESS KEY`); Blur and Upload uses
  blocks as tall as the line, so nothing stays readable.

### Fixed

- History Sync no longer turns itself off when the destination's
  `sync.json` is missing but this device's sync files are still there: it
  says so and retries ("Check the destination's settings").
- Bucket Cleanup keeps a video's `.vtt` captions with it.
- Linux: Tesseract runs single-threaded, so reading an image takes under a
  second instead of passing the check's 3 second limit.

## [0.22.0] - 2026-12-07

### Added

- History Sync (Settings > Sync): upload history, stars, notes, tags,
  collections and short links stay the same on all your devices through a
  storage you already use (S3, WebDAV, SFTP, FTP/FTPS or a folder),
  encrypted with a key made from a passphrase only you know. Devices list,
  Change Passphrase, Remove a device, Turn Off and Delete Sync Data; the
  Library greys uploads whose destination isn't on this PC and can show
  only the destinations here or one device's uploads. Share to Another
  Device can include History Sync, so the other device joins without the
  passphrase.
- Library: star an upload, give it a note, tags (with colors) and
  collections, from the details pane, the row's menu or many at once.
  Starred, Collections, Tags, Galleries and Statistics in the Library's
  sidebar; drop rows on a collection to add them.
- Search syntax: `tag:`, `in:`, `is:starred`, `has:note`, `has:tag`,
  `has:text`, `type:`, `dest:`, `after:`, `before:`, `-word` and quoted
  phrases, with a `?` that explains them and completion for tag and
  collection names.
- Bulk actions on a selection in History and the bucket browser: Copy
  Temporary Links, Download as ZIP (streamed, ZIP64), Share as Gallery from
  existing uploads, Move to Folder, Delete After (moved into the bucket's
  expiring folder, or deleted by Aktar itself when the bucket has no rule
  for it), star, tags and collections, with a result sheet (Retry Failed,
  Copy Report) and Undo.
- Statistics: uploads, what's stored now, by month, type and source, the
  largest files, and an estimated monthly cost per destination from list
  prices (or your own), with Count Everything in the Bucket.
- Search Text in Images: uploaded images are read on this PC (Windows OCR,
  or Tesseract on Linux) in the background, so search finds the text in
  screenshots. The text never leaves this device. Index Older Uploads,
  Rebuild Index and Clear Index in Settings > General.
- FTP and FTPS destinations (explicit or implicit TLS, passive mode, a
  part file renamed into place), on the FTP core shared with the Mac and
  the iPhone. FTPS checks the server's certificate and trusts one that
  fails the check only by its SHA-256 fingerprint, after Test Connection
  asks; a changed certificate that fails the check is refused. Plain FTP
  shows that it sends passwords unencrypted.
- SCP destinations for SSH servers without the SFTP subsystem, with the
  SFTP destination's sign-in and host key check. Where the server runs
  shell commands, uploads go through a part file and Delete and Undo work;
  where it doesn't, Aktar says the file stays on the server.
- Nextcloud destinations: files go over WebDAV and the link is a public
  share made by Nextcloud (share page or direct download, or your own
  Public Base URL). Deleting removes the share too.
- GitHub Repository destinations: each upload is a commit to a branch,
  made with a fine-grained token, and links go through jsDelivr,
  raw.githubusercontent.com or your own URL (GitHub Pages). Files over
  50 MB are refused.
- Immich destinations: photos and videos go to your Immich library and
  the link is an Immich shared link (share page or the original file).
  Deleting removes the link and moves the asset to Immich's trash, and
  never deletes a photo the library already had.
- Imgur destinations with your own Client ID, as a ready-made custom
  uploader (Edit as Custom Uploader opens the full form). Only images.
- Folder destinations: a folder on this computer, such as one a web
  server serves, a OneDrive or Dropbox folder or a mounted NAS share,
  picked or typed. With a Public Base URL links work as for any
  destination; without one the file's path is copied. A folder
  destination stays on this computer (it isn't sent with Share to Another
  Device).
- Share to Another Device sends the new destinations as transfer format 4
  (older versions say they need a newer Aktar). The local API reports the
  kinds `ftp`, `scp`, `github`, `immich` and `local`, and `uploadProvider`
  for Imgur.
- Import from ShareX brings in FTP and FTPS accounts (no longer skipped),
  ownCloud / Nextcloud with share links as Nextcloud, Imgur (enter your
  own Client ID) and local folders. Import from PicGo / PicList brings in
  `github`, `imgur` and `local` uploaders.
- Import from uPic (`uPic_hosts.json`, exported from uPic on a Mac): its
  S3, custom, GitHub and Imgur hosts become destinations.
- Local API: uploads have `starred`, `note`, `tags` and `collections`;
  `query` takes the search syntax and finds text in images
  (`textMatch`); `tag`, `collectionId` and `starred=1` filters;
  `PATCH /v1/uploads/{id}`, `GET /v1/tags` and `GET /v1/collections`.
  Destinations have `capabilities` (keys, list, copy, rename, temporary
  links, expiry rules, file requests, share pages, key links, exists,
  delete), so clients can hide what a destination can't do.

## [0.21.0] - 2026-12-05

### Added

- Custom Uploader, a new kind of destination for upload servers such as
  Zipline, XBackBone, chibisafe, Chevereto, Pomf, Uguu, catbox or a script
  of your own: Aktar sends the file in the HTTP request you describe
  (method, URL, query, headers, multipart form fields or the raw file) and
  takes the link, a thumbnail link and a deletion link from the answer,
  with ShareX's functions ({json:...}, {xml:...}, {regex:...}, {header:...}
  and the rest). Deleting and Undo go through the deletion link. Test
  Connection uploads a tiny PNG, checks the link and deletes it again.
  Redirects are never followed, and plain http is only allowed for this
  computer unless you allow it (docs/custom-uploaders.md).
- Import Uploader File: ShareX `.sxcu` and ishare `.iscu` files become a
  Custom Uploader (ishare's S3, WebDAV and SFTP uploaders become those
  destinations). A review shows where your files and token would go before
  anything is saved. Custom uploaders are shared with another device by QR
  code too (transfer format 3; older versions say they need a newer Aktar).
- Import from ShareX brings in ShareX's custom file uploaders and takes
  ShareX's history for the destinations it added.
- Import from PicGo / PicList (`data.json`, found where they keep it or
  picked) and uPic (`uPic_hosts.json`): their S3, WebDAV, SFTP and custom
  HTTP uploaders become destinations.
- Local API: destinations say `kind: "http"` and `hasShortener`; deleting
  an upload without a deletion link answers 409.

### Fixed

- WebDAV Test Connection says the account can't write only when the server
  refuses the write (403 or 405); a redirect, a wrong password, a full disk
  or a server error is shown as it is.
- Retry, and the automatic retry when the connection comes back, use the
  destination as it is now. A link copied before the upload is kept when it
  still points at the file; otherwise the new link is copied and a
  notification says so.

## [0.20.0] - 2026-12-04

### Added

- Watermark per destination under Image Processing: a text (drawn with
  Inter, SIL OFL, see THIRD_PARTY_NOTICES.md) or a logo, in a corner or the
  middle, at 30, 50, 80 or 100% opacity and 10, 20 or 30% of the photo's
  width. The logo stays on this computer.
- Trash: deleting a file moves it to `.aktar-trash/<date>/` in the bucket
  for 30 days, and Library > Trash restores it with the same link. "Keep
  Deleted Files for 30 Days" per destination, on by default.
- Share pages: Close Link and Reopen Link.
- File requests: Extend and Clone, allowed file types, a message from the
  sender and a Notify URL (ntfy, Slack, Discord or JSON).

### Fixed

- Local API: object keys with `..` or other unsafe parts are refused, at
  most 32 connections are served at once, an encrypted upload returns its
  share page link, and the status says `windows` or `linux` as it should.
- WebDAV: addresses with `..` path parts are refused.

## [0.19.0] - 2026-11-30

### Added

- Copy Text from Screen: the text button in the panel, the tray menu or a
  shortcut. Windows reads it with its own OCR in the languages installed;
  Linux with Tesseract when it's installed.
- Before Upload script per destination: runs on a copy of each file before
  it's uploaded (`.ps1` through PowerShell, `.sh` through sh), can change
  it, rename it (first line it prints) or stop the upload.
- Other S3-Compatible has a Service list (Wasabi, Hetzner, Tigris, Storj,
  IDrive e2, Scaleway, OVHcloud, Akamai, Vultr, Yandex, Filebase, Synology
  C2, Bunny Storage) that fills in the endpoint, region, addressing and
  public URL.
- Image Processing can convert photos to JPEG (transparency onto white) or
  PNG.
- Read QR Code: the QR button in the panel, the tray menu or a shortcut in
  Settings takes an area of the screen with the system's tool and shows
  what its QR codes say, read on this PC. A web link offers Open Link and
  Copy; anything else, or several codes, Copy. Links are never opened on
  their own, nothing is uploaded, and on Windows the clipboard goes back to
  what it held unless Copy was picked.
- Link to copy, per destination: the short or page link as before, always
  the share page's link, or always the file's own link, without a short
  link. Holding Shift while dropping (Windows), or on the panel's Paste and
  Browse, copies another link once; Settings > General picks which.
- Delete after 3, 60, 90, 180 and 365 days, next to 1, 7, 14 and 30. A
  bucket set up by an earlier version keeps its four durations working, and
  Check Again under Auto-Delete adds the rest. A duration the bucket has no
  rule for is never used; the local API says so instead.

## [0.18.0] - 2026-11-28

### Added

- SFTP destinations: upload to any SSH server with SFTP (OpenSSH, Hetzner
  Storage Box, Synology, a VPS) with a server, folder and user name, and a
  password or a private key (ed25519, RSA or ECDSA, OpenSSH or PEM,
  pasted or picked with Choose Key File, with an optional passphrase);
  links come from the Public Base URL. Test Connection shows the server's
  key fingerprint, and saving keeps the key: a server that later shows
  another one is refused before anything is sent, and Test Connection
  shows both fingerprints. Files go up to a part file and are renamed into
  place, so a link never serves half a file; one connection is reused and
  closed after a minute without use. Temporary links, Delete after and
  Request Files are hidden as for WebDAV.
- Share to Another Device and the local API (`kind: "sftp"`) carry SFTP
  destinations, their server key and key passphrase included.
- Import from ShareX brings in SFTP accounts (with their key file when
  it's on this PC) and the ownCloud / Nextcloud uploader as WebDAV; plain
  FTP and FTPS accounts are listed as skipped.
- Previews in the Library: a WebDAV or SFTP folder whose public link
  doesn't load (no web server, or one that wants a password) is read
  through the destination itself, up to 25 MB.

### Changed

- Building from source needs Rust 1.89.

## [0.17.0] - 2026-11-26

### Added

- WebDAV destinations: upload to any WebDAV folder (Nextcloud, ownCloud,
  Synology, Hetzner Storage Box, Apache, nginx, rclone) with a Server URL,
  user name and password; links come from the Public Base URL as for S3.
  Test Connection checks sign-in, upload and the public link. Files of any
  size go up in one streamed request. Temporary links, Delete after,
  Request Files and Set Up Cloudflare R2 follow what the destination can
  do and are hidden for WebDAV.
- Share to Another Device sends WebDAV destinations as transfer format 2,
  which older versions turn down; S3 destinations keep format 1.
- The local API reports each destination's `kind`.

### Fixed

- Linux: on KDE Plasma's Wayland session the panel's title bar showed a
  generic icon. The window now says it's Aktar (app_id and X11 window class
  `Aktar`, matching Aktar.desktop).
- The Library's bucket browser names the root of a WebDAV folder after the
  folder (it was blank).

## [0.16.1] - 2026-11-26

### Fixed

- A destination saved by a newer version (a kind of storage this one doesn't
  know, say) no longer makes every destination disappear: it's kept as it is
  and written back on save. A destination setting this version doesn't know
  (output, image metadata, folders, image processing, hooks) reads as off.
- A destinations.json that can't be read at all is copied to
  destinations.unreadable.json before a new one is saved over it.

## [0.16.0] - 2026-11-25

### Added

- Capture with the screenshot tool you like (Settings > General > Capture),
  so what goes up is the annotated image: on Windows ShareX (Capture starts
  its region capture; its action sends the edited image back with
  `--upload`), Flameshot (Accept uploads), and Greenshot, Snagit or PicPick
  through their own shortcuts and an external command; on Linux Flameshot,
  Satty and Swappy (they edit the desktop's screenshot), and Spectacle
  (Aktar waits up to 10 minutes for its Copy or Save; Stop Waiting in the
  tray menu). The system's own tool stays the default. Undo puts back the
  clipboard from before the capture, as before
- Microsoft Store install: an `aktar-desktop.exe` app execution alias, a
  path that survives updates, for tools that send files to Aktar

## [0.15.1] - 2026-11-16

### Fixed

- Request Files no longer stops at the CORS error when the rule is already
  on the bucket: with a key that can't change bucket settings (an R2 "Object
  Read & Write" token, for one), Aktar now asks the way a browser would and
  carries on if uploads are allowed
- The CORS error says why Aktar couldn't add the rule itself and where to
  add it (for R2, the path in the Cloudflare dashboard)
- Encrypted links: big files (over 200 MB) are decrypted straight into the
  file you save in Chrome and Edge, instead of being held in memory; in other
  browsers the decrypted file is kept in smaller pieces (share page template
  from the Mac repo)
- Share pages no longer make browsers ask for a favicon that isn't there

## [0.15.0] - 2026-11-16

### Added

- Linux: the same app as a .deb, an .rpm and an AppImage (x86_64), built
  from this repository with `scripts/build_linux.sh` and by the Release
  workflow, which also adds the AppImage to `latest.json`. It uses the system tray
  (AppIndicator), keeps keys in the Secret Service (GNOME Keyring,
  KWallet), captures with the desktop's own screenshot tool
  (xdg-desktop-portal, Wayland included), adds Upload with Aktar and Watch
  with Aktar to Files, Dolphin and Nemo, and has `--upload-clipboard`,
  `--upload-and-paste`, `--rename`, `--capture`, `--capture-and-paste`,
  `--undo` and `--panel` (the keyboard shortcuts' actions) for system
  shortcuts where Wayland doesn't allow global ones. Upload and paste uses
  xdotool on X11 and wtype or ydotool on Wayland. The panel is a regular
  window on Linux. The AppImage updates itself; the .deb and .rpm are
  updated by installing the new one

  Tested on Ubuntu 26.04 with GNOME (Wayland) and KDE Plasma 6.6 (Wayland
  and X11), and on Fedora 44 (GNOME, the .rpm and the AppImage). On
  Wayland desktops with data control (Plasma, Sway, Hyprland) the
  clipboard is the Wayland one; GNOME's goes through XWayland, which
  Mutter keeps in step

### Changed

- The repository is now github.com/getaktar/desktop (it was
  getaktar/windows; the old links redirect). Installed copies look for
  updates there.

### Fixed

- `tauri-plugin-deep-link` 2.6.3, whose Linux code builds with the current
  `rust-ini`

## [0.14.0] - 2026-11-10

### Added

- Share pages: turn on Share Page for a destination and every upload's link
  opens a small page next to the file in your bucket, with a preview and a
  download button. Slack, Discord, iMessage and X show a card for it. Copy
  as Markdown or HTML still embeds images, videos and audio from the file
  itself, a custom template has a new {file} variable for the file's own
  link, and the Library has Copy File Link. The page goes with its file on
  Delete, Undo and Delete after, and is written again on Replace File
- Galleries: several files dropped or pasted together (or a folder uploaded
  with its structure) on a destination with share pages get one page and
  one link, with Download all
- Text pages: text, code and JSON up to 256 KB are shown on the page itself,
  highlighted, with Copy Text, Download and Wrap
- Request Files, in the panel and Library > Requests: a link where anyone
  can send files straight into your bucket until it expires (1 hour, 1 day
  or 7 days, up to 20 files). Aktar collects what arrives every 2 minutes
  (or on Check Now), uploads it like any file of that destination, and
  sets up the bucket's CORS rule when the page needs one
- Encrypted links: a destination can encrypt files on this PC before they
  go up (AES-256-GCM), with the key in the link or a password asked for each
  upload. The page decrypts them in the browser; the storage provider only
  sees noise, and a link shortener never sees the key
- Import from ShareX: Settings > Destinations finds ShareX's settings on this
  PC (or reads a picked UploadersConfig.json or .sxb backup) and turns its
  Amazon S3 and Backblaze B2 uploaders into destinations, with secret keys
  read through DPAPI straight into Credential Manager. Its URL-shortener
  custom uploaders become short link settings, and its upload history comes
  along. A review shows what's imported and what's skipped, and each new
  destination's connection is tested right away. On first run without
  destinations, the panel offers the import once

## [0.13.0] - 2026-11-02

### Added

- Capture: a shortcut, Capture in the panel or Capture and Upload in the
  tray menu opens Windows' snipping bar; snip an area, a window or the whole
  screen, and the screenshot is uploaded and its link copied. "Use for",
  image processing and the path template apply as for any image
- The link is copied right away: as soon as Aktar knows where a file goes,
  before its bytes are sent, so even a large video doesn't keep you waiting.
  The link works once the upload is done; a notification says so when it
  takes a while. Turn it off in Settings > General > Uploads
- Uploads made offline wait for the connection instead of failing, and go on
  by themselves when it's back (Retry and Cancel in the panel). An upload
  whose link was copied is kept until it's done, so it goes on after Aktar
  quits or the PC restarts, to the same link
- Upload and paste: "Upload clipboard and paste the link" and "Capture,
  upload and paste the link" paste the link where you're typing, in GitHub,
  Slack, Linear or anywhere else
- Undo: for 10 seconds after an upload (in the panel, with a shortcut, and
  from the upload's notification), Undo deletes the file and its short link
  and puts back what was on the clipboard. An upload still going is stopped.
  What a password manager copied is never put back; the clipboard is
  emptied instead
- Text and links on the clipboard upload too: text as a .txt, .md or .json
  file, and a copied link's file is downloaded and uploaded to your bucket
  (web pages are refused). The local API's `upload-clipboard` and
  aktar://upload-clipboard take them as well

### Changed

- Text files that are UTF-8 are uploaded with `charset=utf-8`, so browsers
  show accented and Turkish letters correctly
- The new shortcuts are off until you set them in Settings > General >
  Keyboard shortcuts

## [0.12.0] - 2026-10-26

### Security

- Updated the app's dependencies for the security fixes published since
  0.11.0: Tauri 2.12.5 and its plugins, rustls, hyper and the AWS SDK on
  the Rust side, React 19.3.1 and Vite 8.3.5 for the interface

### Added

- The Aktar plugin for Obsidian can pair with Aktar in one click, the way
  the Raycast extension does (`aktar://connect?callback=obsidian://aktar-connect`).
  Aktar asks first; only that exact callback is accepted, and nothing else
  the link carries is passed on.

## [0.11.0] - 2026-10-08

### Security

- Thumbnails of files in a bucket no longer use the file's name on disk:
  a name with `\`, `..` or a drive letter, which someone else with access
  to the bucket could give a file, could make Aktar write that file
  anywhere in your user folder. It's now downloaded under a fixed name in
  Aktar's temp folder, and only pictures, videos, documents and audio
  files are downloaded for a thumbnail at all
- Names in the bucket (the Library, the local API, the thumbnail folder)
  can no longer contain `\` or `:`
- Import from Another Device now shows where the destination sends things
  before it's saved (endpoint, bucket, public URL, short link, webhook
  hosts, "Use For" rules, custom template), also when updating one that's
  already here. Webhooks and "Use For" rules are only imported when you
  turn them on there
- Watched folders check again that a file is still inside the folder right
  before it goes to the Recycle Bin or the Uploaded folder, refuse an
  Uploaded folder that's a link to somewhere else, and never replace a
  file that appears in Uploaded at the same moment. A folder that's a
  link into Aktar's own or temp folders can't be watched
- `aktar://watch/resume` links now ask before resuming watched folders you
  paused
- Short links from a shortener must be http:// or https:// links, and
  links in HTML output are escaped
- Previews only download from your destinations' addresses and links in
  History
- The local API has a new `GET /v1/hello` that lets the CLI and the
  Raycast extension check they're talking to Aktar before they send your
  token

### Changed

- A PowerShell (`.ps1`) After Upload script gets an empty argument in
  place of a value that starts with `-`, which PowerShell would read as one
  of the script's parameters. The value is still in the `AKTAR_*`
  environment variables and the JSON input

## [0.10.0] - 2026-10-07

### Added

- Clean URLs: `{short}` in a path template becomes a random 7-character
  code (0-9, A-Z, a-z, from the system's secure random generator), for
  links like `files.example.com/A7kdP2x.png`. It never replaces a file:
  on Amazon S3 and Cloudflare R2 the upload is only written if the key is
  new (`If-None-Match: *`, also when completing a multipart upload), on
  other providers the key is checked first; a taken key gets a whole new
  code, and after 5 tries the upload fails with nothing overwritten.
  New destinations use `{year}/{month}/{short}.{ext}`; saved ones keep
  their path. Set Up Cloudflare R2 uses `{short}.{ext}` with a domain of
  your own and the new default with r2.dev
- A Presets menu next to the destination's path: Clean URL (Recommended),
  Short with Date and Original File Name
- A destination whose links use a domain of your own and whose path has
  no `{short}` suggests Clean URLs in its form, with an example on that
  domain; the note can be dismissed for each destination
- Short links with your own shortener: a destination's new Short Links
  section picks Shlink, YOURLS, Kutt, Dub, Short.io or a custom HTTP
  request, with its address, domain and API key (kept in Credential
  Manager), a Test button, "Only shorten links longer than" and "Also
  shorten temporary links" (for shorteners that can expire links; the
  short link expires with the temporary link). After an upload the short
  link is what's copied (URL, Markdown, HTML, and `{url}`, `{shortUrl}`
  and `{longUrl}` in a custom template) and what the QR code shows; an
  expiring upload's short link expires with it. If it can't be created
  the original link is copied and a notification offers Retry. http://
  addresses need "Allow insecure HTTP". Hosted shorteners are marked as
  seeing every link and click. The shorteners are described by the same
  definitions file as in the Mac app
- History shows an upload's short link with its clicks and last click,
  and offers Copy Short Link, Copy Original Link, Create Short Link and
  Delete Short Link (also in the panel's recent uploads); earlier short
  links are listed with their status
- Deleting a file deletes its short links too; one that can't be deleted
  is marked "may still exist" and you're told. Renaming or moving a file
  in the bucket view points its short link at the new path when the
  shortener can (and keeps the old file if that fails); otherwise it
  warns first. A reused duplicate reuses its short link, Replace File
  keeps it, and Remove from History forgets an upload's short link
  records (the short links themselves are left alone)
- Import ShareX Configuration (.sxcu) in the Short Links section reads a
  ShareX custom URL shortener into a custom HTTP request. It first shows
  where your token will be sent (host, method, endpoint, and which
  headers or parameters carry it); secrets found in the file are moved to
  Credential Manager. Configurations that use regular expressions,
  `{response}`, file fields, `{select}`, `{prompt}` or other ShareX
  syntax are refused with the reason, and http:// needs "Allow insecure
  HTTP". Testing a custom HTTP shortener with a delete request deletes
  the test link again, and says whether that worked
- Local API: uploads have `shortUrl` (null without one) and their formats
  use it; `short=1` or `short=0` on an upload overrides the destination
  for that upload; `GET` and `POST /v1/uploads/{id}/short-link` read
  (with clicks) or create an upload's short link; moving an object
  reports `shortLinkStatus`, and deleting one cleans up its uploads'
  short links
- Webhooks and scripts after an upload get `upload.shortUrl` (null
  without one), also for watched folders
- Share to Another Device carries the destination's short link settings
  and token, in the same format as the Mac app

### Fixed

- Import from Another Device keeps the destination's Cloudflare API token
  that came with it

## [0.9.0] - 2026-10-06

### Added

- Set Up Cloudflare R2: opens Cloudflare's token page with the permissions
  filled in, and with the pasted token creates the bucket (or uses an
  existing one), turns on public links (the r2.dev address or a domain on
  the Cloudflare account), saves the destination with keys made from the
  token, and tests it. The token itself isn't stored. It's the main button
  in Settings > Destinations when there's no destination yet

## [0.8.0] - 2026-10-05

### Added

- Nine more languages: Traditional Chinese, Korean, Italian, Dutch, Polish,
  Russian, Ukrainian, Indonesian and Vietnamese

### Fixed

- The confirmation for an `aktar://upload-clipboard` link no longer says
  "from the clipboard" twice when the clipboard holds an image

## [0.7.0] - 2026-10-05

### Added

- "Use for" in a destination's settings: pick the kinds of files (images,
  videos, audio, documents, archives) and extensions that go there. An
  upload that doesn't name a destination (the clipboard shortcut, the
  panel, File Explorer, Send to, the local API) goes to the destination
  that claims the file's extension, else its kind, else the default one.
  Files of one drop that land in different destinations have their links
  copied together, and the panel says where files go under the destination
  picker
- A keyboard shortcut for each destination that uploads the clipboard
  straight there
- Replace File in History and the bucket view: a new file goes to the same
  key, so its link keeps working. The history entry keeps its date and gets
  the new file's size and thumbnail, with "Replaced" and when. A file under
  a "Delete after" folder starts its days again
- Short cache time for a destination: every upload there is sent with a
  one-minute cache time, so a replaced file shows up everywhere within about
  a minute. And an optional Cloudflare zone ID and API token (Zone > Cache
  Purge) that clear a replaced file from Cloudflare's cache right away, also
  for a watched folder that replaces its upload to keep the link
- After Upload in a destination's settings: webhooks and scripts that run
  after each upload there and each replace, like a watched folder's
  Automation
- Local API: uploads without `destinationId` follow "Use for";
  `POST /v1/uploads/{id}/replace` and `PUT /v1/destinations/{id}/objects`
  replace a file in place; destinations list `useFor`, `shortCache`,
  `hasCloudflarePurge` and `hooks`. The README shows automation with the
  CLI, Power Automate Desktop and Task Scheduler
- Share to Another Device carries "Use for", the cache settings, the
  Cloudflare token and the webhooks (scripts stay on the PC they were
  picked on; shortcuts aren't shared)

### Fixed

- Files uploaded through the local API, from the Raycast extension or the
  CLI, now get thumbnails. Before, they were made without the file's
  extension, so none could be made

## [0.6.0] - 2026-10-05

### Added

- Thumbnails for videos, PDFs, RAW and HEIC photos, Office documents and
  more, made by the same Windows thumbnailer Explorer uses, in History, the
  tray panel and the bucket view. Files already in a bucket get one when
  they're shown (up to 25 MB), and a file's details show its thumbnail when
  there's no other preview
- A Thumbnails setting for each destination: Off (nothing is made or
  downloaded), On This PC (the default) or In the Bucket, which also saves
  them to a folder of your choice in the bucket so your other devices can
  show them. A thumbnail in the bucket is deleted, renamed, moved and
  expires together with its file, and its folder is hidden in the bucket
  view and the local API. Leaving that mode asks whether to delete the
  thumbnails already there. Shared with Share to Another Device
- Videos and audio files play right in a file's details in History and the
  bucket view, streamed from the bucket (private buckets too) without
  downloading them first. Nothing loads until you click Play
- Local API: `GET /v1/uploads/{id}/thumbnail` and
  `GET /v1/destinations/{id}/thumbnail?key=` return a file's thumbnail as
  a PNG (`px` sets its size, `generate=0` only returns one that's at hand),
  for the Raycast extension's icons and previews
- Settings > General shows how much space thumbnails take on this PC, with
  Clear to remove them all (they're made again when shown)

### Changed

- Thumbnails are sharper (512 pixels instead of 320) yet take about a tenth
  of the space, as WebP instead of PNG

## [0.5.1] - 2026-10-04

### Fixed

- "Reuse links for duplicate files" no longer hands out a link that now
  serves a different file. With a path like `{filename}.{ext}`, a file
  uploaded under a name another file has since taken is uploaded again,
  and so is one whose file in the bucket changed size or was written
  after it was uploaded
- A large upload that's picked up where it stopped no longer keeps its old
  name in the bucket after you rename the file or change the destination's
  path. It starts over under the new name, and the unfinished upload is
  removed from the bucket
- "Delete Remote File" no longer reports success while the file stays in
  the bucket when Credential Manager can't be read. The entry is kept and
  the error shown, so you can try again
- "Remove location" and "Remove all" now also clean WebP, AVIF and GIF
  images. A photo that can't be cleaned isn't uploaded, as before. The
  destination form now says that videos keep their location
- Requests to your bucket (listing, deleting, renaming, checking an
  upload) now give up after a minute instead of waiting forever on a
  connection that stopped answering
- Uploads into a folder from the Library or the local API no longer
  overwrite a file that appeared under the same name in the meantime, on
  Amazon S3 and Cloudflare R2. They take the next free name instead, and a
  name with a random suffix after " 999"
- Opening several items in File Explorer's "Upload with Aktar" now uploads
  the ones that are files even when one of them isn't (a library, a
  phone's folder)
- File names in HTML and Markdown output are now escaped, so a name with
  `<`, `&` or brackets no longer breaks the copied markup

### Security

- Images over 100 megapixels are no longer converted, compressed, resized
  or given a thumbnail, so a small file claiming huge dimensions can't use
  up all memory. They go up as they are, still without the metadata the
  destination removes
- "Save Image…" for a QR code now saves only where you pick in its save
  dialog, which Aktar opens itself
- HTML, SVG, XML and JavaScript files are now uploaded to download when
  their link is opened, instead of running as a page on your bucket's
  domain. They still show in an `<img>` where that applies
- `aktar://upload-clipboard` and `aktar://watch/pause` links now ask first,
  saying what would be uploaded and where. Pause minutes from links and
  the local API must be a whole number, up to a year
- Scripts for watched folders can only be picked in Aktar's own file
  dialog, and webhooks only use plain http:// for this PC or your local
  network. Webhooks no longer follow redirects to another host. Scripts
  you already set up keep working
- The Library and the local API no longer accept names with `.` or `..`
  folders, empty folder names, a leading `/` or control characters, and
  file names can no longer add folders to a generated path
- Transfer links now expire after an hour. Links made by older versions
  still open
- A transfer link copied from "Share to Another Device" is cleared from
  the clipboard when the window closes, and it and the local API token
  are kept out of Windows' clipboard history
- Previews download at most 25 MB, only follow redirects on the same
  host, and skip larger files up front
- The local API refuses bodies over 5 GB and drops a connection that sends
  nothing for a minute. Windows can't upload Aktar's own data files

## [0.5.0] - 2026-10-03

### Added

- Move a destination to another device: "Share to Another Device…" in a
  destination's menu shows a QR code and a transfer code; on the other
  device (Mac, Windows, iPhone or Android), "Import from Another Device…"
  scans the code with the camera or takes the pasted link, asks for the
  transfer code (formatted as XXXX-XXXX-XXXX as you type), and adds the
  destination right away, keys included. If it's already there, you pick
  "Update Existing" or "Add as Copy", with a warning when the update would
  upload somewhere else. The connection is then tested on its own and the
  result shown, with "Edit" to open the destination form; a failed test
  leaves the destination saved. The keys are encrypted with the transfer
  code, which is never part of the QR code or the link, and the window
  closes itself after 10 minutes. Also on the Welcome window, and through
  `aktar://import` links, which never import anything without the code

## [0.4.1] - 2026-10-03

### Fixed

- Deleting the files of a large batch that was waiting for "Upload" or
  "Skip" now withdraws the question. Before, the question stayed until
  Aktar restarted, and the folder held every new file back behind it
  instead of uploading it

## [0.4.0] - 2026-10-02

### Added

- Watched folders (Settings > Watched Folders): files that land in a folder
  you pick upload on their own. "Upload Screenshots Automatically" watches
  Windows' Screenshots folder and copies each screenshot's link. Each folder
  has its own destination, path, link and "Delete after", which files it
  takes (all, images, videos, or your own patterns, sizes, and subfolders),
  what happens when a file changes (ignore it, upload it again, or replace
  the upload and keep its link), what happens to the original afterwards
  (keep it, move it to the Recycle Bin, or into an "Uploaded" subfolder),
  and whether the link is copied and how you're notified. Aktar waits
  until a file is completely written, skips partial downloads and
  temporary files, notices renames, asks before uploading more than 50
  files at once, retries uploads that failed on the network, and picks up
  what arrived while it was closed or paused
- Pause watching for an hour, until tomorrow, or until you resume, from
  Settings, the panel, or the tray menu; or automatically on battery power
  or a metered network
- Webhooks and scripts for a watched folder, run after each upload with its
  details as JSON
- "When a file is deleted" for each watched folder: keep the uploaded file
  (the default), or delete it from the bucket too, a few seconds after the
  file is deleted from the folder. Not when the upload reused an earlier
  upload's link or another file still uses it, never for Aktar's own moves
  to the Recycle Bin or "Uploaded". "Ask before deleting" (on by default)
  asks about every deletion in the panel, Settings, and a notification, and
  nothing is deleted until you answer; with it off, deleting more than 50
  files at once still asks first. A file saved in place by deleting and
  writing it again, or renamed, keeps its upload
- "Watch with Aktar" in File Explorer's right-click menu for folders. The
  Microsoft Store version now has "Upload with Aktar" and "Watch with
  Aktar" in the menu too
- `{folder}` and `{subpath}` in the object path: the watched folder's name
  and the file's folder inside it
- The Library shows which watched folder an upload came from, with a
  filter for them
- Local API: `GET /v1/watched-folders`, `POST /v1/watched-folders/pause`,
  `/resume` and `/{id}` (`{"enabled": false}`), and `watching` in
  `/v1/status`. Links: `aktar://watch`, `aktar://watch/pause?minutes=60`,
  `aktar://watch/resume`

### Changed

- The local API's upload reply also has `reused` inside `upload`, where the Mac app puts it

## [0.3.0] - 2026-10-01

### Added

- Show QR Code for an upload, in the Library (a row's right-click menu,
  the details pane) and in the panel's recent uploads: a sharp QR code of
  the link that would be copied (a fresh temporary link when the
  destination copies those), with Copy Image and Save Image as PNG
- Reuse links for duplicate files (Settings > General, on by default):
  uploading a file that's already in the same destination, with the same
  "Delete after", copies the existing link instead of uploading it again.
  Not for folders keeping their structure, ZIPs made from folders, or
  uploads to a chosen name (the bucket browser, the local API's prefix). The
  local API's upload response says `"reused": true` when that happened
- `{md5}` and `{sha256}` in the object path: the file's checksum, for
  names that only change when the contents do
- Rename before upload: hold Alt while dropping files on the panel (or
  clicking Browse), or set the new "Rename and upload clipboard" shortcut
  in Settings, and name each upload before it goes up. The extension stays
- Image Processing for each destination: convert photos and screenshots to
  WebP or AVIF, recompress them (90%, 80% or 65%), and scale them down to a
  longest side of 3840 to 1024 px. Off by default. Covers JPEG, PNG, HEIC
  (with Windows' HEIF Image Extensions), WebP, TIFF and BMP; GIFs, SVGs
  and files inside ZIPs are left alone. The image metadata setting still
  decides what EXIF the new file keeps, and the color profile is kept
- Big files go up in parts, up to 4 at a time, so there's no 5 GB limit
  any more. A part that fails on a bad connection is tried again, Retry
  continues from the parts already sent, and so does uploading the same
  file again after Aktar was closed ("Resuming upload…"). Cancel throws the
  sent parts away; unfinished uploads are cleaned up after 7 days

## [0.2.0] - 2026-10-01

Catches up with Aktar for Mac 0.9.1.

### Added

- "Upload with Aktar" in File Explorer's right-click menu for files and
  folders (under "Show more options" on Windows 11), and Aktar in the "Send
  to" menu. Not in the Microsoft Store version yet, which can't add them
- Upload profiles: each destination keeps its own "Copy as" (URL, Markdown,
  HTML or custom), "Link", "Delete after", "Image metadata" and "Folders",
  set in the destination's Upload Defaults. The panel's "Delete after" and
  "Link" choices are saved for the selected destination. Duplicate in a
  destination's menu in Settings starts another profile on the same bucket
  with the same keys
- A "Link" choice in the panel and in Upload Defaults: copy the public URL,
  or a temporary link valid for 5 minutes, 15 minutes, 1 hour, 24 hours or
  7 days, which also works for private buckets
- Copy Temporary Link for uploads in the panel's recent list and in the
  Library, with the same durations as the bucket browser
- Image metadata: photos lose their GPS location before they're uploaded
  (the default), lose all metadata (camera, lens, date, location), or are
  uploaded as they are. Orientation and color profile are kept and the
  image isn't recompressed. If the metadata can't be removed, the upload
  stops instead of sharing the location. Covers JPEG, HEIC, PNG and TIFF,
  from every way of uploading
- Folder uploads: drop a folder on the panel, send it from File Explorer,
  or copy it and use the shortcut. It goes up as one ZIP (the default) or
  file by file with its subfolders under a new folder in the bucket, with
  all the links copied at once when it's done. Hidden files such as .env,
  .git, desktop.ini and Thumbs.db are left out either way, and photos lose
  their metadata inside a ZIP too. A folder dropped into the bucket browser
  keeps its structure, and the local API always zips
- Test Connection shows each step on its own line, with the HTTP status
  when the test file's public link doesn't open and what to do about it

## [0.1.2] - 2026-09-30

The first Windows versions, with the features of Aktar for Mac 0.4.1 and
its expiring uploads (Mac 0.5.0 and 0.5.1).

### Added

- Upload panel in the notification area: drag & drop, clipboard paste (files
  copied in File Explorer, or images), or file picker
- Global "paste & upload" shortcut (default Ctrl+Shift+Alt+U), customizable
  in Settings > General
- Bring-your-own S3-compatible storage (Amazon S3, Cloudflare R2, Backblaze B2,
  DigitalOcean Spaces, MinIO, or any other S3-compatible endpoint), with
  credentials kept in Windows Credential Manager
- "Use path-style addressing" for S3-compatible servers without a
  subdomain per bucket
- Multiple destinations, switchable per upload
- Upload progress, and cancelling or removing uploads from the panel and
  the Library
- Upload history with search, thumbnails, and previews (images, PDFs, text,
  Markdown)
- Copy link as URL, Markdown, HTML, or a custom template
- Bucket browser in the Library window: browse each destination's bucket
  folder by folder, search the whole bucket, preview files, copy links or
  temporary links, upload into a folder, create folders, rename or move
  files, and delete them
- Raycast integration: the same opt-in local API as the Mac app (127.0.0.1
  only, token-protected), and `aktar://` links (`upload-clipboard`,
  `library`, `settings`, `connect`)
- Expiring uploads: "Delete after" 1, 7, 14, or 30 days next to the
  destination picker, available once the destination's bucket has Aktar's
  lifecycle rules (set up from the picker or the destination's settings,
  keeping the bucket's other rules exactly as they are, including ones like
  R2's default multipart rule). They go under `tmp/{N}d/` and the bucket
  deletes them. "Turn Off..." in the destination's settings stops offering
  it, optionally removing Aktar's rules from the bucket. The local API takes
  `expires=`
- Automatic updates from GitHub releases, verified before installing, and
  installed while Aktar isn't in use
- Launch at sign-in
- A Microsoft Store (MSIX) package alongside the installer, updated by the
  Store
- English, Turkish, German, French, Spanish, Brazilian Portuguese, Japanese,
  and Simplified Chinese. The language can be changed in Settings without
  restarting
