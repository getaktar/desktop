import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Input,
  Link,
  Menu,
  MenuDivider,
  MenuItem,
  MenuItemRadio,
  MenuList,
  MenuPopover,
  MenuTrigger,
  ProgressBar,
  Text,
} from "@fluentui/react-components";
import {
  ArrowDownloadRegular,
  ArrowUploadRegular,
  ChevronDownRegular,
  ClipboardPasteRegular,
  DismissRegular,
  EyeRegular,
  FolderOpenRegular,
  MoreHorizontalRegular,
  QrCodeRegular,
  RecordRegular,
  ScanTextRegular,
  ScreenshotRegular,
  SettingsRegular,
  StopRegular,
  TextNumberListLtrRegular,
  MailInboxArrowDownRegular,
  ChatLockRegular,
  TimerRegular,
  TrayItemRemoveRegular,
  WifiOffRegular,
} from "@fluentui/react-icons";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ask, message, open } from "@tauri-apps/plugin-dialog";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { ConfirmDialog, MenuEntries, type MenuEntry } from "../components/Dialogs";
import { QrCodeDialog } from "../components/QrCodeDialog";
import { RequestFilesDialog } from "../components/RequestFilesDialog";
import { ShareOnceDialog } from "../components/ShareOnceDialog";
import { shortLinkMenu } from "../components/shortLinkMenu";
import { temporaryLinkMenu } from "../components/temporaryLinkMenu";
import { ExpiryBadge, FileIcon, Thumbnail } from "../components/FileVisuals";
import { JobStatusLine } from "../components/JobStatus";
import {
  api,
  canDo,
  canShareOnce,
  effectiveDeleteAfterDays,
  canDeleteRemotely,
  destinationOf,
  errorMessage,
  events,
  expiryChoices,
  expiryDurations,
  expiryRuleDurations,
  expiryRulesActive,
  temporaryLinkDurations,
  type DestinationConfig,
  type Job,
  type NameRequest,
  type PasswordRequest,
  type UploadRecord,
} from "../lib/api";
import {
  durationLabel,
  expiryRulesExplanation,
  formatRecord,
  recordLink,
  destinationProviderName,
  rulesStatusMessage,
  temporaryLinkLabel,
  withoutScheme,
  deleteMessage,
} from "../lib/format";
import { useDestinations, useHistory, useJobs, useLive, useSettings, useTauriEvent, useWatched } from "../lib/hooks";
import { sharex, type ShareXStatus } from "../lib/sharex";
import { useI18n } from "../lib/i18n";
import { LargeBatchBanners, PauseControl, watchingStatus } from "./settings/WatchedFolders";
import { isLinux } from "../lib/platform";
import CombineDialog from "../components/CombineDialog";
import { capturesApi, imageUrl, stepsApi, useRecentCaptures, useSteps, type CaptureAction, type CaptureInfo } from "../lib/captures";
import { recordingApi, useRecordingStatus, videoLength } from "../lib/recording";

export default function Panel() {
  const { t } = useI18n();
  const [destinations] = useDestinations();
  const [jobs] = useJobs();
  const [records] = useHistory();
  const [settings] = useSettings();
  const [names, refreshNames] = useLive<NameRequest[]>(api.pendingNames, [events.namesChanged], []);
  const [passwords, refreshPasswords] = useLive<PasswordRequest[]>(api.pendingPasswords, [events.passwordsChanged], []);
  // Uploads Undo would take back right now (the last one, for 10 seconds).
  const [undoable] = useLive<string[]>(api.undoableUploads, [events.undoChanged, events.historyChanged], []);
  // "Import your ShareX uploaders?", once, before the first destination.
  const [shareX] = useLive<ShareXStatus | null>(sharex.status, [events.settingsChanged, events.destinationsChanged], null);
  const [isSettingUpExpiry, setIsSettingUpExpiry] = useState(false);
  const [requestingFiles, setRequestingFiles] = useState(false);
  const [sharingOnce, setSharingOnce] = useState(false);
  const [isTargeted, setIsTargeted] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const root = useRef<HTMLDivElement>(null);

  // The window sizes itself to its content.
  useLayoutEffect(() => {
    const element = root.current;
    if (!element) return;
    const report = () => api.setPanelHeight(Math.ceil(element.getBoundingClientRect().height));
    const observer = new ResizeObserver(report);
    observer.observe(element);
    report();
    return () => observer.disconnect();
  }, []);

  useTauriEvent(events.panelShown, () => setNotice(null));
  // Share Text Once… from the tray.
  const takeShareOnce = () => {
    api
      .takeShareOnceRequest()
      .then((requested) => requested && setSharingOnce(true))
      .catch(() => {});
  };
  useEffect(takeShareOnce, []);
  useTauriEvent(events.shareOnceRequested, takeShareOnce);

  const tRef = useRef(t);
  tRef.current = t;

  useEffect(() => {
    const unlisten = getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "enter" || payload.type === "over") {
        setIsTargeted(true);
      } else if (payload.type === "leave") {
        setIsTargeted(false);
      } else if (payload.type === "drop") {
        setIsTargeted(false);
        // Alt held while dropping: name each file first; Shift: copy the
        // link Settings picks for it. The drop itself doesn't say which
        // keys were down, so ask right away.
        Promise.all([api.altKeyDown().catch(() => false), api.shiftKeyDown().catch(() => false)])
          .then(([rename, shift]) => uploadDropped(payload.paths, tRef.current, rename, shift))
          .then(setNotice)
          .then(refreshNames);
        // Take focus, so the next click elsewhere closes the panel.
        getCurrentWindow().setFocus();
      }
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, []);

  const uploadClipboard = async (shift = false) => {
    const uploaded = await api.uploadClipboard(shift).catch(() => false);
    setNotice(uploaded ? null : t("The clipboard has nothing to upload: no file, image, link or text."));
  };

  /** With `rename` (Alt held on Browse), each file is named first; with
   * `shift`, the link Settings picks for Shift is copied. */
  const browse = async (rename = false, shift = false) => {
    // The file picker takes focus; that mustn't close the panel.
    await api.setPanelShowingDialog(true);
    try {
      const selection = await open({ multiple: true, directory: false });
      if (Array.isArray(selection) && selection.length > 0) setNotice(await uploadDropped(selection, t, rename, shift));
      refreshNames();
    } finally {
      await api.setPanelShowingDialog(false);
      getCurrentWindow().setFocus();
    }
  };

  // Shortcuts that work while the panel has focus.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      // Escape that closed a menu or dialog is theirs, not the panel's.
      if (event.defaultPrevented || document.querySelector("[role='dialog'], [role='alertdialog'], [role='menu']")) return;
      const typing = (event.target as HTMLElement | null)?.closest("input, textarea");
      if (event.key === "Escape") api.hidePanel();
      else if (event.ctrlKey && event.key.toLowerCase() === "v" && !typing) uploadClipboard(event.shiftKey);
      else if (event.ctrlKey && event.key === ",") api.openWindow("settings");
      else if (event.ctrlKey && event.key.toLowerCase() === "o") browse();
      else if (event.ctrlKey && event.key.toLowerCase() === "q") api.quitApp();
      else return;
      event.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const activeJobs = jobs.filter((job) => job.state.kind !== "succeeded" && job.state.kind !== "cancelled");
  const recent = records.slice(0, 3);
  const currentDestination = defaultDestination(destinations);
  // Off for a destination whose bucket doesn't have the lifecycle rules,
  // whatever the setting says: nothing uploaded there expires.
  const deleteAfterDays = effectiveDeleteAfterDays(settings, currentDestination);
  const rulesActive = expiryRulesActive(settings, currentDestination?.id);
  // With no destination yet, both show as before (and can't be used).
  const showsDeleteAfter = !currentDestination || canDo(currentDestination, "expiryRules");
  const showsLink = !currentDestination || canDo(currentDestination, "temporaryLinks");
  const canRequestFiles = destinations.some((destination) => canDo(destination, "fileRequests"));
  const canShareTextOnce = destinations.some(canShareOnce);

  const setUpExpiry = async () => {
    if (!currentDestination) return;
    setIsSettingUpExpiry(true);
    // Files already in those folders would start expiring with the rules,
    // so that's confirmed first.
    const inUse = await api.expiryPrefixesInUse(currentDestination, null).catch(() => [] as string[]);
    if (inUse.length > 0) {
      await api.setPanelShowingDialog(true);
      let confirmed = false;
      try {
        confirmed = await ask(
          t(
            "{0} already hold files. Once the rules are set up, the bucket deletes them too when they're older than the folder's number of days.",
            inUse.join(", "),
          ),
          {
            title: t("Files already in these folders will be deleted"),
            kind: "warning",
            okLabel: t("Set Up Anyway"),
            cancelLabel: t("Cancel"),
          },
        );
      } finally {
        await api.setPanelShowingDialog(false);
        getCurrentWindow().setFocus();
      }
      if (!confirmed) {
        setIsSettingUpExpiry(false);
        return;
      }
    }
    let failure: string | null = null;
    try {
      // Saved credentials; success updates the settings, which enables
      // the durations.
      const check = await api.setUpExpiryRules(currentDestination, null);
      if (check.status.kind !== "active") failure = rulesStatusMessage(check.status.kind, t);
    } catch (error) {
      failure = errorMessage(error);
    } finally {
      setIsSettingUpExpiry(false);
    }
    if (failure === null) return;
    // The dialog takes focus; that mustn't close the panel.
    await api.setPanelShowingDialog(true);
    try {
      await message(expiryRulesExplanation(t), { title: failure, kind: "warning", okLabel: t("OK") });
    } finally {
      await api.setPanelShowingDialog(false);
      getCurrentWindow().setFocus();
    }
  };

  return (
    <div ref={root} className={`panel ${isTargeted ? "panel-targeted" : ""}`}>
      {destinations.length === 0 ? (
        <div className="panel-empty">
          <Text weight="semibold" size={400}>
            Aktar
          </Text>
          <Text size={200} className="secondary">
            {t("Connect your own S3-compatible storage to start uploading.")}
          </Text>
          <Button appearance="primary" onClick={() => api.openWindow("onboarding")}>
            {t("Connect Storage")}
          </Button>
          {shareX?.showBanner && (
            <div className="panel-sharex">
              <Text weight="semibold">{t("Import your ShareX uploaders?")}</Text>
              <Text size={200} className="secondary">
                {t("Aktar found ShareX’s settings on this PC. Its S3 and Backblaze B2 uploaders can become destinations.")}
              </Text>
              <div className="inline-row">
                <Button size="small" appearance="primary" onClick={() => sharex.openImport()}>
                  {t("Import")}
                </Button>
                <Button size="small" appearance="subtle" onClick={() => sharex.dismissOffer()}>
                  {t("Not Now")}
                </Button>
              </div>
            </div>
          )}
        </div>
      ) : (
        <>
          <div className="panel-header">
            <Text weight="semibold" size={400}>
              {t("Upload")}
            </Text>
            <div className="inline-row">
              {(canRequestFiles || destinations.length === 0) && (
                <Button
                  appearance="subtle"
                  size="small"
                  icon={<MailInboxArrowDownRegular />}
                  aria-label={t("Request Files…")}
                  title={t("Request Files…")}
                  onClick={() => setRequestingFiles(true)}
                />
              )}
              {canShareTextOnce && (
                <Button
                  appearance="subtle"
                  size="small"
                  icon={<ChatLockRegular />}
                  aria-label={t("Share Text Once…")}
                  title={t("Share Text Once…")}
                  onClick={() => setSharingOnce(true)}
                />
              )}
              <Button
                appearance="subtle"
                size="small"
                icon={<ScanTextRegular />}
                aria-label={t("Copy Text from Screen…")}
                title={t("Copy Text from Screen…")}
                onClick={() => api.copyTextFromScreen()}
              />
              <Button
                appearance="subtle"
                size="small"
                icon={<QrCodeRegular />}
                aria-label={t("Read QR Code…")}
                title={t("Read QR Code…")}
                onClick={() => api.readQrCode()}
              />
              <Button
                appearance="subtle"
                size="small"
                icon={<SettingsRegular />}
                aria-label={t("Settings")}
                title={t("Settings")}
                onClick={() => api.openWindow("settings")}
              />
            </div>
          </div>

          <DestinationPicker destinations={destinations} />
          {/* Only what the destination's storage can do (not WebDAV). */}
          {(showsDeleteAfter || showsLink) && (
            <div className="picker-row">
              {showsDeleteAfter && (
                <DeleteAfterPicker
                  destination={currentDestination}
                  days={deleteAfterDays}
                  available={rulesActive}
                  durations={expiryRuleDurations(settings, currentDestination?.id)}
                  isSettingUp={isSettingUpExpiry}
                  onSetUp={setUpExpiry}
                />
              )}
              {showsLink && <LinkPicker destination={currentDestination} />}
            </div>
          )}

          <div
            className={`dropzone ${isTargeted ? "dropzone-targeted" : ""}`}
            title={t("Hold Alt to rename files before they upload")}
          >
            {isTargeted ? (
              <>
                <ArrowDownloadRegular fontSize={28} className="accent" />
                <Text weight="semibold">{t("Release to upload")}</Text>
              </>
            ) : (
              <>
                <ArrowUploadRegular fontSize={28} className="secondary" />
                <Text weight="semibold">{t("Drop files here")}</Text>
                <div className="dropzone-buttons">
                  <Button size="small" icon={<ClipboardPasteRegular />} onClick={(event) => uploadClipboard(event.shiftKey)}>
                    {t("Paste")}
                  </Button>
                  <Button size="small" icon={<FolderOpenRegular />} onClick={(event) => browse(event.altKey, event.shiftKey)}>
                    {t("Browse")}
                  </Button>
                  <Button
                    size="small"
                    icon={<ScreenshotRegular />}
                    title={
                      settings?.captureTool === "aktar"
                        ? t("Select an area, a window or the screen and upload it")
                        : isLinux
                        ? t("Take a screenshot with your desktop’s screenshot tool and upload it")
                        : t("Snip an area, a window or the whole screen with Windows’ snipping tool and upload it")
                    }
                    onClick={() => api.captureScreen()}
                  >
                    {t("Capture")}
                  </Button>
                  <RecordButton />
                </div>
              </>
            )}
            {/* Always in view while it's on, so it's never forgotten. */}
            {deleteAfterDays > 0 && (
              <Text size={200} className="dropzone-expiry">
                <TimerRegular />
                {deleteAfterDays === 1 ? t("Deletes after 1 day") : t("Deletes after {0} days", deleteAfterDays)}
              </Text>
            )}
          </div>
          {notice && (
            <Text size={200} className="secondary panel-notice">
              {notice}
            </Text>
          )}

          <WatchRow />

          {settings?.captureTool === "aktar" && <StepsRow />}

          {settings?.captureTool === "aktar" && <RecentCaptures />}

          <div className="recent">
            <div className="recent-header">
              <Text weight="semibold" size={300}>
                {t("Recent uploads")}
              </Text>
              <Link onClick={() => api.openWindow("library")}>{t("See all")}</Link>
            </div>
            {activeJobs.length === 0 && recent.length === 0 ? (
              <div className="recent-empty">
                <TrayItemRemoveRegular fontSize={22} className="secondary" />
                <Text size={200} className="secondary">
                  {t("No uploads yet")}
                </Text>
                <Text size={100} className="secondary">
                  {t("Your recent uploads will appear here.")}
                </Text>
              </div>
            ) : (
              // Scrolls once there are many uploads in flight, so the list
              // never pushes past the bottom of the screen.
              <div className="recent-list">
                {activeJobs.map((job) => (
                  <JobRow key={job.id} job={job} />
                ))}
                {recent.map((record) => (
                  <RecentRow
                    key={record.id}
                    record={record}
                    destinations={destinations}
                    undoable={undoable.includes(record.id)}
                    onError={setNotice}
                  />
                ))}
              </div>
            )}
          </div>
        </>
      )}
      <NameDialog request={names[0] ?? null} onResolved={refreshNames} />
      <RequestFilesDialog open={requestingFiles} onClose={() => setRequestingFiles(false)} />
      <ShareOnceDialog open={sharingOnce} onClose={() => setSharingOnce(false)} />
      <PasswordDialog request={names.length === 0 ? (passwords[0] ?? null) : null} onResolved={refreshPasswords} />
    </div>
  );
}

/** Recent Captures: Aktar's own captures still on this PC (the 20 newest
 * are in the tray menu too), each with its actions. */
function RecentCaptures() {
  const { t } = useI18n();
  const captures = useRecentCaptures();
  const [combining, setCombining] = useState(false);
  if (captures.length === 0) return null;
  const stills = captures.filter((capture) => capture.duration === undefined || capture.duration === null);
  return (
    <div className="recent">
      <div className="recent-header">
        <Text weight="semibold" size={300}>
          {t("Recent Captures")}
        </Text>
        {stills.length >= 2 && (
          <Button size="small" appearance="subtle" onClick={() => setCombining(true)}>
            {t("Combine…")}
          </Button>
        )}
        <CombineDialog open={combining} onClose={() => setCombining(false)} />
      </div>
      <div className="recent-captures">
        {captures.slice(0, 8).map((capture) => (
          <CaptureTile key={capture.id} capture={capture} />
        ))}
      </div>
    </div>
  );
}

/** Record (the Mac repo's docs/screen-recording.md): the overlay in
 * record mode, or Stop with the time while a recording runs. */
function RecordButton() {
  const { t } = useI18n();
  const status = useRecordingStatus();
  if (status) {
    return (
      <Button size="small" icon={<StopRegular />} title={t("Stop Recording")} onClick={() => void recordingApi.action("stop")}>
        {status.elapsed}
      </Button>
    );
  }
  return (
    <Button size="small" icon={<RecordRegular />} title={t("Record an area, a window or the whole screen")} onClick={() => void recordingApi.toggle()}>
      {t("Record")}
    </Button>
  );
}

function CaptureTile({ capture }: { capture: CaptureInfo }) {
  const { t } = useI18n();
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let created: string | null = null;
    capturesApi
      .thumbnail(capture.id)
      .then((bytes) => {
        created = imageUrl(bytes);
        setUrl(created);
      })
      .catch(() => {});
    return () => {
      if (created) URL.revokeObjectURL(created);
    };
  }, [capture.id, capture.edited]);
  const run = (action: CaptureAction) => () => capturesApi.action(capture.id, action).catch(() => {});
  // A recording's Edit opens the trim editor; it has no Pin, and gets
  // Convert to GIF (a new upload) unless it was recorded as a GIF.
  const recording = capture.duration !== undefined && capture.duration !== null;
  const items: MenuEntry[] = [
    capture.url ? { label: t("Copy Link"), onClick: run("copyLink") } : { label: t("Upload"), onClick: run("upload") },
    { label: t("Copy"), onClick: run("copy") },
    { label: t("Edit"), onClick: run("edit") },
    ...(recording ? (capture.gif ? [] : [{ label: t("Convert to GIF"), onClick: run("gif") }]) : [{ label: t("Pin"), onClick: run("pin") }]),
    { label: t("Save…"), onClick: run("save") },
  ];
  return (
    <Menu>
      <MenuTrigger disableButtonEnhancement>
        <button type="button" className="recent-capture" title={new Date(capture.createdAt).toLocaleString()}>
          {url && <img src={url} alt="" draggable={false} />}
          {capture.url && <span className="uploaded-dot" aria-label={t("Uploaded")} />}
          {recording && <span className="duration-badge small">{videoLength(capture.duration ?? 0)}</span>}
        </button>
      </MenuTrigger>
      <MenuPopover>
        <MenuList>
          <MenuEntries items={items} />
        </MenuList>
      </MenuPopover>
    </Menu>
  );
}

/** "Watching 2 folders" (or "Watching paused"), what's waiting and going
 * up, and Pause or Resume; with the large batches waiting for a go-ahead.
 * Only once there's a watched folder. */
/** Step capture (the Mac repo's docs/capture-editor.md, "Step capture"):
 * Start Steps, or while it runs the count, Show and Finish…. */
function StepsRow() {
  const { t } = useI18n();
  const steps = useSteps();
  if (!steps) return null;
  return (
    <div className="watch-row">
      <TextNumberListLtrRegular fontSize={18} className={steps.active ? "accent" : "secondary"} />
      <div className="recent-text">
        <Text size={200} className="ellipsis">
          {steps.active ? t("Steps: {0}", steps.steps.length) : t("Steps")}
        </Text>
      </div>
      {steps.active ? (
        <>
          <Button size="small" appearance="subtle" onClick={() => void stepsApi.start()}>
            {t("Show")}
          </Button>
          <Button size="small" disabled={steps.steps.length === 0} onClick={() => void stepsApi.requestFinish()}>
            {t("Finish…")}
          </Button>
        </>
      ) : (
        <Button size="small" appearance="subtle" onClick={() => void stepsApi.start()}>
          {t("Start Steps")}
        </Button>
      )}
    </div>
  );
}

function WatchRow() {
  const { t, locale } = useI18n();
  const [overview] = useWatched();
  if (!overview || overview.folders.length === 0) return null;
  const waiting = overview.folders.reduce((sum, folder) => sum + folder.waiting, 0);
  const uploading = overview.folders.reduce((sum, folder) => sum + folder.uploading, 0);
  const counts = [];
  if (waiting > 0) counts.push(t("{0} waiting", waiting));
  if (uploading > 0) counts.push(t("{0} uploading", uploading));
  return (
    <>
      <div className="watch-row">
        <EyeRegular fontSize={18} className={overview.paused ? "secondary" : "accent"} />
        <div className="recent-text">
          <Text size={200} className="ellipsis" title={watchingStatus(overview, t, locale)}>
            {overview.paused ? t("Watching paused") : watchingStatus(overview, t, locale)}
          </Text>
          {counts.length > 0 && (
            <Text size={100} className="secondary ellipsis">
              {counts.join(" · ")}
            </Text>
          )}
        </div>
        <PauseControl overview={overview} size="small" />
      </div>
      <LargeBatchBanners folders={overview.folders} />
    </>
  );
}

/** "Name This Upload", for each file waiting for its name: dropped with
 * Alt held, or from the "Rename and upload clipboard" shortcut. The name
 * replaces the file's own; the extension stays. */
function NameDialog({ request, onResolved }: { request: NameRequest | null; onResolved: () => void }) {
  const { t } = useI18n();
  const [value, setValue] = useState("");
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!request) return;
    setValue(request.name);
    window.setTimeout(() => {
      input.current?.focus();
      input.current?.select();
    }, 0);
  }, [request?.id]);

  const resolve = (name: string | null) => {
    if (!request) return;
    api
      .resolveName(request.id, name)
      .catch(() => {})
      .then(onResolved);
  };

  return (
    <Dialog open={request !== null} onOpenChange={(_, data) => !data.open && resolve(null)}>
      <DialogSurface className="name-surface">
        <form
          onSubmit={(event) => {
            event.preventDefault();
            resolve(value);
          }}
        >
          <DialogBody>
            <DialogTitle>{t("Name This Upload")}</DialogTitle>
            <DialogContent>
              <Input
                ref={input}
                className="name-input"
                value={value}
                aria-label={t("Name This Upload")}
                contentAfter={request?.extension ? <Text className="secondary">.{request.extension}</Text> : undefined}
                onChange={(_, data) => setValue(data.value)}
              />
            </DialogContent>
            <DialogActions>
              <Button appearance="secondary" onClick={() => resolve(null)}>
                {t("Cancel")}
              </Button>
              <Button appearance="primary" type="submit">
                {t("Upload")}
              </Button>
            </DialogActions>
          </DialogBody>
        </form>
      </DialogSurface>
    </Dialog>
  );
}

/** "Encrypt With a Password", for uploads to an "Ask for a Password"
 * destination: the files are encrypted with it before they go up, and the
 * link alone doesn't open them. Empty or cancelled uploads nothing. */
function PasswordDialog({ request, onResolved }: { request: PasswordRequest | null; onResolved: () => void }) {
  const { t } = useI18n();
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!request) return;
    setValue("");
    setBusy(false);
    window.setTimeout(() => input.current?.focus(), 0);
  }, [request?.id]);

  const resolve = (password: string | null) => {
    if (!request) return;
    setBusy(true);
    api
      .resolvePassword(request.id, password)
      .catch(() => {})
      .then(() => {
        setValue("");
        onResolved();
      });
  };

  const files = request ? (request.count > 1 ? t("{0} files", request.count) : request.filename) : "";
  return (
    <Dialog open={request !== null} onOpenChange={(_, data) => !data.open && resolve(null)}>
      <DialogSurface className="name-surface">
        <form
          onSubmit={(event) => {
            event.preventDefault();
            resolve(value === "" ? null : value);
          }}
        >
          <DialogBody>
            <DialogTitle>{t("Password for This Upload")}</DialogTitle>
            <DialogContent>
              <Text block size={200} className="secondary">
                {request ? `${files} · ${request.destinationName}` : ""}
              </Text>
              <Input
                ref={input}
                className="name-input"
                type="password"
                autoComplete="new-password"
                value={value}
                aria-label={t("Password")}
                placeholder={t("Password")}
                onChange={(_, data) => setValue(data.value)}
              />
              <Text block size={200} className="secondary">
                {t("Share the password separately; the link alone doesn’t open the file.")}
              </Text>
            </DialogContent>
            <DialogActions>
              <Button appearance="secondary" onClick={() => resolve(null)}>
                {t("Cancel")}
              </Button>
              <Button appearance="primary" type="submit" disabled={busy || value === ""}>
                {t("Upload")}
              </Button>
            </DialogActions>
          </DialogBody>
        </form>
      </DialogSurface>
    </Dialog>
  );
}

/** Queues dropped or picked files and folders, and returns a notice when
 * none of them could be: virtual items (an Outlook attachment, an image
 * dragged out of a browser) come with no file path at all. With no
 * destination, Rust itself explains and opens Welcome. */
async function uploadDropped(paths: string[], t: ReturnType<typeof useI18n>["t"], rename = false, shift = false): Promise<string | null> {
  const queued = paths.length === 0 ? 0 : await api.uploadFiles(paths, undefined, rename, shift).catch(() => -1);
  if (queued === 0) return t("This item can’t be uploaded. Save it as a file first, then drop the file.");
  return null;
}

function destinationLabel(destination: DestinationConfig, t: ReturnType<typeof useI18n>["t"]) {
  return `${destination.name} · ${destinationProviderName(destination, t)}`;
}

function defaultDestination(destinations: DestinationConfig[]): DestinationConfig | undefined {
  return destinations.find((destination) => destination.isDefault) ?? destinations[0];
}

function DestinationPicker({ destinations }: { destinations: DestinationConfig[] }) {
  const { t, language } = useI18n();
  const current = defaultDestination(destinations);
  // Where files go when another destination claims them ("Use for").
  const [hints, setHints] = useState<string[]>([]);
  useEffect(() => {
    api.routingHints().then(setHints).catch(() => setHints([]));
  }, [destinations, language]);
  return (
    <>
      <div className="destination-picker">
        <Text size={200} className="secondary">
          {t("Destination")}
        </Text>
        <Menu
          checkedValues={{ destination: current ? [current.id] : [] }}
          onCheckedValueChange={(_, data) => {
            const id = data.checkedItems[0];
            if (id) api.setDefaultDestination(id);
          }}
        >
          <MenuTrigger disableButtonEnhancement>
            <Button className="destination-button" icon={<ChevronDownRegular />} iconPosition="after">
              <span className="ellipsis">{current ? destinationLabel(current, t) : t("No destination")}</span>
            </Button>
          </MenuTrigger>
          <MenuPopover>
            <MenuList>
              {destinations.map((destination) => (
                <MenuItemRadio key={destination.id} name="destination" value={destination.id}>
                  {destinationLabel(destination, t)}
                </MenuItemRadio>
              ))}
            </MenuList>
          </MenuPopover>
        </Menu>
      </div>
      {hints.length > 0 && (
        <div className="routing-hints">
          {hints.map((hint) => (
            <Text key={hint} size={200} className="secondary">
              {hint}
            </Text>
          ))}
        </div>
      )}
    </>
  );
}

/** "Delete after", kept for the selected destination: it applies to every
 * upload from the panel, the shortcut, and the tray, not to ones into a
 * chosen bucket folder. The durations are only offered once the
 * destination's bucket has the lifecycle rules; until then the menu offers
 * to set them up, and `days` (the effective value) is 0. */
function DeleteAfterPicker({
  destination,
  days,
  available,
  durations,
  isSettingUp,
  onSetUp,
}: {
  destination: DestinationConfig | undefined;
  days: number;
  available: boolean;
  /** The durations whose rule the bucket has. */
  durations: number[];
  isSettingUp: boolean;
  onSetUp: () => void;
}) {
  const { t } = useI18n();
  const canSetUp = destination !== undefined;
  return (
    <div className="destination-picker">
      <Text size={200} className="secondary">
        {t("Delete after")}
      </Text>
      <Menu
        checkedValues={{ deleteAfter: [String(days)] }}
        onCheckedValueChange={(_, data) => {
          const value = Number(data.checkedItems[0]);
          if (destination && available && !Number.isNaN(value)) api.setDestinationExpiry(destination.id, value);
        }}
      >
        <MenuTrigger disableButtonEnhancement>
          <Button
            className="destination-button"
            icon={<ChevronDownRegular />}
            iconPosition="after"
            aria-label={t("Delete after")}
          >
            <span className="ellipsis">{days > 0 ? durationLabel(days, t) : t("Off")}</span>
          </Button>
        </MenuTrigger>
        <MenuPopover>
          <MenuList>
            <MenuItemRadio name="deleteAfter" value="0" disabled={!available}>
              {t("Off")}
            </MenuItemRadio>
            {(available ? expiryChoices(durations, days) : expiryDurations).map((duration) => (
              <MenuItemRadio key={duration} name="deleteAfter" value={String(duration)} disabled={!available}>
                {durationLabel(duration, t)}
              </MenuItemRadio>
            ))}
            {!available && canSetUp && (
              <>
                <MenuDivider />
                {/* Stays open, so "Setting Up…" shows and the durations
                    turn on in place once it's done. */}
                <MenuItem persistOnClick disabled={isSettingUp} onClick={onSetUp}>
                  {isSettingUp ? t("Setting Up…") : t("Set Up Auto-Delete…")}
                </MenuItem>
              </>
            )}
          </MenuList>
        </MenuPopover>
      </Menu>
    </div>
  );
}

/** Public URL or a temporary link, for the selected destination. */
function LinkPicker({ destination }: { destination: DestinationConfig | undefined }) {
  const { t } = useI18n();
  const current = destination?.temporaryLink ?? null;
  return (
    <div className="destination-picker">
      <Text size={200} className="secondary">
        {t("Link")}
      </Text>
      <Menu
        checkedValues={{ link: [String(current ?? "")] }}
        onCheckedValueChange={(_, data) => {
          const value = data.checkedItems[0];
          if (destination) api.setDestinationLink(destination.id, value ? Number(value) : null);
        }}
      >
        <MenuTrigger disableButtonEnhancement>
          <Button
            className="destination-button"
            icon={<ChevronDownRegular />}
            iconPosition="after"
            disabled={!destination}
            aria-label={t("Link")}
            title={t(
              "Copy the public URL after an upload, or a temporary link that stops working after this long. Temporary links also work for private buckets.",
            )}
          >
            <span className="ellipsis">{temporaryLinkLabel(current, t)}</span>
          </Button>
        </MenuTrigger>
        <MenuPopover>
          <MenuList>
            <MenuItemRadio name="link" value="">
              {temporaryLinkLabel(null, t)}
            </MenuItemRadio>
            {temporaryLinkDurations.map((seconds) => (
              <MenuItemRadio key={seconds} name="link" value={String(seconds)}>
                {temporaryLinkLabel(seconds, t)}
              </MenuItemRadio>
            ))}
          </MenuList>
        </MenuPopover>
      </Menu>
    </div>
  );
}

function JobRow({ job }: { job: Job }) {
  const { t } = useI18n();
  const failed = job.state.kind === "failed";
  const cancelLabel = failed ? t("Remove") : job.linkCopied ? t("Cancel and take back the copied link") : t("Cancel");
  return (
    <div className="recent-row">
      <div className="thumb thumb-icon" style={{ width: 32, height: 32, borderRadius: 6 }}>
        <FileIcon filename={job.filename} size={16} />
      </div>
      <div className="recent-text">
        <Text size={200} className="ellipsis">
          {job.filename}
        </Text>
        {job.source && (
          <Text size={100} className="secondary ellipsis">
            {t("Watched: {0}", job.source)}
          </Text>
        )}
        {job.state.kind === "uploading" || job.state.kind === "waiting" || job.state.kind === "converting" ? (
          <>
            <ProgressBar
              thickness="medium"
              value={(job.state.kind === "uploading" || job.state.kind === "converting") && job.state.progress > 0 ? job.state.progress : undefined}
            />
            <JobStatusLine job={job} />
          </>
        ) : job.state.kind === "offline" ? (
          <div className="inline-row">
            <WifiOffRegular fontSize={12} className="secondary" />
            <Text size={100} className="secondary ellipsis" title={job.state.message}>
              {t("Waiting for a connection")}
            </Text>
            <Link className="small-link" onClick={() => api.retryJob(job.id)}>
              {t("Retry")}
            </Link>
          </div>
        ) : job.state.kind === "failed" ? (
          <div className="inline-row">
            <Text size={100} className="text-error ellipsis" title={job.state.message}>
              {t("Upload failed")}
            </Text>
            <Link className="small-link" onClick={() => api.retryJob(job.id)}>
              {t("Retry")}
            </Link>
          </div>
        ) : null}
      </div>
      <Button
        size="small"
        appearance="subtle"
        icon={<DismissRegular />}
        aria-label={cancelLabel}
        title={cancelLabel}
        onClick={() => (failed ? api.dismissJob(job.id) : api.cancelJob(job.id))}
      />
    </div>
  );
}


function RecentRow({
  record,
  destinations,
  undoable,
  onError,
}: {
  record: UploadRecord;
  destinations: DestinationConfig[];
  /** Undo is offered for it (right after it's uploaded). */
  undoable: boolean;
  onError: (message: string) => void;
}) {
  const { t } = useI18n();
  const [settings] = useSettings();
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [showingQr, setShowingQr] = useState(false);
  // The short link when the upload has one.
  const copy = (mode: "url" | "markdown" | "html") =>
    api.copyText(formatRecord(record, mode, settings?.customTemplate));

  const deleteRemote = async () => {
    setConfirmingDelete(false);
    try {
      const failures = await api.deleteRemote([record.id]);
      if (failures[record.id]) onError(failures[record.id]);
    } catch (error) {
      onError(errorMessage(error));
    }
  };

  const items: MenuEntry[] = [
    ...shortLinkMenu(record, destinations, t, onError),
    { label: t("Copy Markdown"), onClick: () => copy("markdown") },
    { label: t("Copy HTML"), onClick: () => copy("html") },
    ...temporaryLinkMenu(record, destinations, t, onError),
    { label: t("Show QR Code"), onClick: () => setShowingQr(true) },
    "divider",
    { label: t("Open in Browser"), onClick: () => api.openUrl(recordLink(record)) },
    { label: t("Show in Library"), onClick: () => api.openWindow("library") },
    ...(canDeleteRemotely(destinationOf(record, destinations), record)
      ? (["divider", { label: t("Delete Remote File…"), destructive: true, onClick: () => setConfirmingDelete(true) }] as MenuEntry[])
      : []),
  ];

  return (
    <div className="recent-row">
      <Thumbnail record={record} size={32} />
      <button type="button" className="recent-text plain-button" onClick={() => copy("url")} title={t("Copy URL")}>
        <Text size={200} className="ellipsis">
          {record.localFilename}
        </Text>
        <span className="inline-row recent-subtitle">
          <Text size={100} className="secondary ellipsis">
            {withoutScheme(recordLink(record))}
          </Text>
          <ExpiryBadge expiresAt={record.expiresAt} />
        </span>
      </button>
      <Button size="small" onClick={() => copy("url")}>
        {t("Copy")}
      </Button>
      {/* Next to Copy, never in its place: a click meant for Copy mustn't
          delete the upload. */}
      {undoable && (
        <Button
          size="small"
          appearance="subtle"
          title={t("Delete this upload and its short link, and put back what was on the clipboard")}
          onClick={() => api.undoUpload(record.id).catch((error) => onError(errorMessage(error)))}
        >
          {t("Undo")}
        </Button>
      )}
      <Menu>
        <MenuTrigger disableButtonEnhancement>
          <Button size="small" appearance="subtle" icon={<MoreHorizontalRegular />} aria-label={t("More")} />
        </MenuTrigger>
        <MenuPopover>
          <MenuList>
            <MenuEntries items={items} />
          </MenuList>
        </MenuPopover>
      </Menu>
      <ConfirmDialog
        open={confirmingDelete}
        title={t("Delete “{0}” from {1}?", record.localFilename, record.destinationName)}
        message={deleteMessage(1, destinations.some((d) => d.id === record.destinationId && d.trash !== false), t)}
        confirmLabel={t("Delete Remote File")}
        destructive
        onCancel={() => setConfirmingDelete(false)}
        onConfirm={deleteRemote}
      />
      <QrCodeDialog record={showingQr ? record : null} destinations={destinations} onClose={() => setShowingQr(false)} />
    </div>
  );
}
