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
  ArrowDownRegular,
  ArrowUpRegular,
  CheckmarkCircleRegular,
  CheckmarkRegular,
  ChevronDownRegular,
  ChevronUpDownRegular,
  ClipboardPasteRegular,
  CloudRegular,
  DismissRegular,
  EyeRegular,
  FolderOpenRegular,
  FolderRegular,
  GlobeRegular,
  InfoRegular,
  LinkRegular,
  LockClosedRegular,
  MoreCircleRegular,
  MoreHorizontalRegular,
  PauseCircleRegular,
  QrCodeRegular,
  RecordRegular,
  ScreenshotRegular,
  ServerRegular,
  SettingsRegular,
  StopRegular,
  TextNumberListLtrRegular,
  TimerRegular,
  TrayItemRemoveRegular,
  WarningRegular,
  WifiOffRegular,
} from "@fluentui/react-icons";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ask, message, open } from "@tauri-apps/plugin-dialog";
import { forwardRef, memo, useEffect, useLayoutEffect, useRef, useState, type ButtonHTMLAttributes, type ReactElement, type ReactNode } from "react";

import { ConfirmDialog, MenuEntries, type MenuEntry } from "../components/Dialogs";
import { QrCodeDialog } from "../components/QrCodeDialog";
import { RequestFilesDialog } from "../components/RequestFilesDialog";
import { ShareOnceDialog } from "../components/ShareOnceDialog";
import { LimitedUploadDialog, UntilDateDialog } from "../components/EdgeLinkDialogs";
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
  edgeLinkDays,
  edgeLinkDaysOf,
  type DestinationConfig,
  type Job,
  type NameRequest,
  type PasswordRequest,
  type UploadRecord,
  copiedLinkLabels,
} from "../lib/api";
import {
  durationLabel,
  expiryRulesExplanation,
  formatRecord,
  recordLink,
  destinationProviderName,
  rulesStatusMessage,
  temporaryLinkLabel,
  edgeLinkLabel,
  withoutScheme,
  deleteMessage,
} from "../lib/format";
import { steppedProgress, useDestinations, useGrowingCount, useJobs, useLive, useRecentUploads, useReducedMotion, useSettings, useTauriEvent, useWatched } from "../lib/hooks";
import { sharex, type ShareXStatus } from "../lib/sharex";
import { useI18n } from "../lib/i18n";
import { LargeBatchBanners, PauseControl, watchingStatus } from "./settings/WatchedFolders";
import { isLinux } from "../lib/platform";
import CombineDialog from "../components/CombineDialog";
import { capturesApi, imageUrl, stepsApi, useRecentCaptures, useSteps, type CaptureAction, type CaptureInfo } from "../lib/captures";
import { recordingApi, useRecordingStatus, videoLength } from "../lib/recording";
import aktarMark from "../assets/aktar-mark.png";
import { MiddleText } from "../components/MiddleText";
import { useOwnLinkUsedUp } from "../lib/ownLink";
import { goesToTrash } from "../lib/usedUp";
import { dialogSubmit } from "../lib/forms";

export default function Panel() {
  const { t } = useI18n();
  const [destinations] = useDestinations();
  const [jobs] = useJobs();
  const recent = useRecentUploads(3);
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
  // Upload with a Download Limit… (docs/aktar-edge.md, E2): its dialog asks
  // for the downloads first, then the files.
  const [uploadingLimited, setUploadingLimited] = useState(false);
  const [isTargeted, setIsTargeted] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const root = useRef<HTMLDivElement>(null);

  // The window sizes itself to its content. A newly created panel is shown
  // by its first report (panel.rs), so on Windows that one waits until the
  // page has painted: shown before, the window sits empty until it has.
  // WebKitGTK runs no animation frames for a window that isn't on screen,
  // so on Linux the page reports at once, as it always did there.
  useLayoutEffect(() => {
    const element = root.current;
    if (!element) return;
    let painted = isLinux;
    const report = () => {
      if (painted) api.setPanelHeight(Math.ceil(element.getBoundingClientRect().height));
    };
    const observer = new ResizeObserver(report);
    observer.observe(element);
    report();
    // The second frame's callback runs after the first frame was painted.
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => {
        painted = true;
        report();
      });
    });
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
    };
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

  /** The files for Upload with a Download Limit…, picked after the
   * downloads were chosen; null when cancelled. */
  const chooseLimitedFiles = async (): Promise<string[] | null> => {
    // The file picker takes focus; that mustn't close the panel.
    await api.setPanelShowingDialog(true);
    try {
      const selection = await open({ multiple: true, directory: false });
      return Array.isArray(selection) && selection.length > 0 ? selection : null;
    } finally {
      await api.setPanelShowingDialog(false);
      getCurrentWindow().setFocus();
    }
  };
  // ...from the tray.
  const takeLimited = () => {
    api
      .edgeTakeLimitedUploadRequest()
      .then((requested) => requested && setUploadingLimited(true))
      .catch(() => {});
  };
  useEffect(takeLimited, []);
  useTauriEvent(events.edgeLimitedUploadRequested, takeLimited);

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
  // A few hundred files at once: the rest of the rows as they scroll into view.
  const shownJobs = useGrowingCount(activeJobs.length, 30, ".recent-list");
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
  const canUploadLimited = destinations.some((destination) => destination.edge);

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
        <>
          <AppRow showsMore={false} />
          <div className="panel-card panel-empty">
            <span className="panel-empty-icon">
              <ServerRegular fontSize={22} />
            </span>
            <Text weight="semibold" size={400}>
              {t("Connect your storage")}
            </Text>
            <Text size={200} className="secondary">
              {t("Connect your own S3-compatible storage to start uploading.")}
            </Text>
            <Button appearance="primary" onClick={() => api.openWindow("onboarding")}>
              {t("Connect Storage")}
            </Button>
            <Button icon={<QrCodeRegular />} onClick={() => api.openWindow("onboarding")}>
              {t("Import from Another Device")}
            </Button>
            <Link onClick={() => api.openWindow("onboarding")}>{t("No bucket yet? Create one step by step")}</Link>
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
          <Text size={200} className="secondary panel-keys-note">
            <LockClosedRegular />
            {isLinux ? t("No account. Keys stay in your keyring.") : t("No account. Keys stay in Windows Credential Manager.")}
          </Text>
        </>
      ) : (
        <>
          <AppRow
            showsMore
            canRequestFiles={canRequestFiles}
            canShareTextOnce={canShareTextOnce}
            onRequestFiles={() => setRequestingFiles(true)}
            onShareTextOnce={() => setSharingOnce(true)}
            canUploadLimited={canUploadLimited}
            onUploadLimited={() => setUploadingLimited(true)}
          />

          {/* The destination over its Delete after and Link choices, or a
              note where its storage can't do them; the card keeps its
              height either way. */}
          <div className="panel-card destination-card">
            <DestinationPicker destinations={destinations} />
            <div className="destination-card-choices">
              {showsDeleteAfter || showsLink ? (
                <>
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
                  {showsDeleteAfter && showsLink && <span className="choice-divider" aria-hidden="true" />}
                  {showsLink && <LinkPicker destination={currentDestination} />}
                </>
              ) : (
                <Text size={200} className="secondary destination-card-note">
                  <InfoRegular />
                  <span className="ellipsis">{t("Links on this destination are permanent")}</span>
                </Text>
              )}
            </div>
          </div>

          <div
            className={`dropzone ${isTargeted ? "dropzone-targeted" : ""}`}
            title={t("Hold Alt to rename files before they upload")}
          >
            <span className="dropzone-circle">{isTargeted ? <ArrowDownRegular fontSize={18} /> : <ArrowUpRegular fontSize={18} />}</span>
            <Text weight="semibold" className="dropzone-title">
              {isTargeted ? t("Release to upload") : t("Drop files here")}
            </Text>
            <Text size={200} className="secondary ellipsis dropzone-subtitle">
              {isTargeted && currentDestination
                ? t("to {0}", destinationLabel(currentDestination, t))
                : t("The link is copied before the upload finishes")}
            </Text>
            {isTargeted ? (
              <div className="dropzone-hints">
                <span className="dropzone-hint">
                  <kbd>Alt</kbd>
                  {t("Rename first")}
                </span>
                {(settings?.shiftCopiedLink ?? "file") !== "best" && (
                  <span className="dropzone-hint">
                    <kbd>Shift</kbd>
                    {t(copiedLinkLabels[settings?.shiftCopiedLink ?? "file"])}
                  </span>
                )}
              </div>
            ) : (
              <>
                <div className="dropzone-tiles">
                  <button type="button" className="dropzone-tile" onClick={(event) => uploadClipboard(event.shiftKey)}>
                    <ClipboardPasteRegular fontSize={18} />
                    <TileLabel text={t("Paste")} />
                  </button>
                  <button type="button" className="dropzone-tile" onClick={(event) => browse(event.altKey, event.shiftKey)}>
                    <FolderOpenRegular fontSize={18} />
                    <TileLabel text={t("Browse")} />
                  </button>
                  <button
                    type="button"
                    className="dropzone-tile"
                    title={
                      settings?.captureTool === "aktar"
                        ? t("Select an area, a window or the screen and upload it")
                        : isLinux
                        ? t("Take a screenshot with your desktop’s screenshot tool and upload it")
                        : t("Snip an area, a window or the whole screen with Windows’ snipping tool and upload it")
                    }
                    onClick={() => api.captureScreen()}
                  >
                    <ScreenshotRegular fontSize={18} />
                    <TileLabel text={t("Capture")} />
                  </button>
                  <RecordTile />
                </div>
                <RoutingHints destinations={destinations} />
              </>
            )}
          </div>
          {notice && (
            <Text size={200} className="secondary panel-notice">
              {notice}
            </Text>
          )}

          <RecordingStrip />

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
                {activeJobs.slice(0, shownJobs.count).map((job) => (
                  <JobRow key={job.id} job={job} />
                ))}
                {shownJobs.hasMore && <div ref={shownJobs.end} aria-hidden />}
                {recent.slice(0, Math.max(1, 4 - activeJobs.length)).map((record) => (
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
      <LimitedUploadDialog open={uploadingLimited} choose={chooseLimitedFiles} onClose={() => setUploadingLimited(false)} />
      <PasswordDialog request={names.length === 0 ? (passwords[0] ?? null) : null} onResolved={refreshPasswords} />
    </div>
  );
}

/** The panel's top line: the logo and name (on Linux, whose window title
 * already says Aktar, "Upload destination"), More and Settings. */
function AppRow({
  showsMore,
  canRequestFiles = false,
  canShareTextOnce = false,
  onRequestFiles,
  onShareTextOnce,
  canUploadLimited = false,
  onUploadLimited,
}: {
  showsMore: boolean;
  canRequestFiles?: boolean;
  canShareTextOnce?: boolean;
  onRequestFiles?: () => void;
  onShareTextOnce?: () => void;
  canUploadLimited?: boolean;
  onUploadLimited?: () => void;
}) {
  const { t } = useI18n();
  const items: MenuEntry[] = [
    ...(canRequestFiles ? [{ label: t("Request Files…"), onClick: () => onRequestFiles?.() }] : []),
    ...(showsMore ? [{ label: t("New Note…"), onClick: () => void api.openWindow("note") }] : []),
    ...(canShareTextOnce ? [{ label: t("Share Text Once…"), onClick: () => onShareTextOnce?.() }] : []),
    ...(canUploadLimited ? [{ label: t("Upload with a Download Limit…"), onClick: () => onUploadLimited?.() }] : []),
    ...(showsMore || canRequestFiles || canShareTextOnce || canUploadLimited ? (["divider"] as MenuEntry[]) : []),
    { label: t("Copy Text from Screen…"), onClick: () => void api.copyTextFromScreen() },
    { label: t("Read QR Code…"), onClick: () => void api.readQrCode() },
  ];
  return (
    <div className="panel-header">
      {isLinux ? (
        <Text weight="semibold" size={300} className="secondary">
          {t("Upload destination")}
        </Text>
      ) : (
        <span className="panel-brand">
          <img src={aktarMark} alt="" width={16} height={12} />
          <Text weight="semibold" size={400}>
            Aktar
          </Text>
        </span>
      )}
      <div className="inline-row">
        {showsMore && (
          <Menu>
            <MenuTrigger disableButtonEnhancement>
              <Button appearance="subtle" size="small" icon={<MoreCircleRegular />} aria-label={t("More")} title={t("More")} />
            </MenuTrigger>
            <MenuPopover>
              <MenuList>
                <MenuEntries items={items} />
              </MenuList>
            </MenuPopover>
          </Menu>
        )}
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
  );
}

/** Where files go when another destination claims them ("Use for"). */
function RoutingHints({ destinations }: { destinations: DestinationConfig[] }) {
  const { language } = useI18n();
  const [hints, setHints] = useState<string[]>([]);
  useEffect(() => {
    api.routingHints().then(setHints).catch(() => setHints([]));
  }, [destinations, language]);
  if (hints.length === 0) return null;
  return (
    <div className="routing-hints">
      {hints.map((hint) => (
        <Text key={hint} size={200} className="secondary ellipsis">
          {hint}
        </Text>
      ))}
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
        {captures.slice(0, 4).map((capture) => (
          <CaptureTile key={capture.id} capture={capture} />
        ))}
      </div>
    </div>
  );
}

/** Record (the Mac repo's docs/screen-recording.md): the overlay in
 * record mode, or Stop while a recording runs. */
/** A dropzone tile's label: a size smaller when it doesn't fit in its
 * language (measured with the real font), cut with "…" only after that;
 * the whole word stays in the tooltip. */
function TileLabel({ text }: { text: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  const [tight, setTight] = useState(false);
  useLayoutEffect(() => {
    const label = ref.current;
    if (!label) return;
    const check = () => {
      label.classList.remove("tile-label-tight");
      const overflows = label.scrollWidth > label.clientWidth + 0.5;
      label.classList.toggle("tile-label-tight", overflows);
      setTight(overflows);
    };
    check();
    const observer = new ResizeObserver(check);
    observer.observe(label.parentElement ?? label);
    return () => observer.disconnect();
  }, [text]);
  return (
    <span ref={ref} title={tight ? text : undefined}>
      {text}
    </span>
  );
}

function RecordTile() {
  const { t } = useI18n();
  const status = useRecordingStatus();
  return (
    <button
      type="button"
      className="dropzone-tile"
      title={status ? t("Stop Recording") : t("Record an area, a window or the whole screen")}
      onClick={() => void (status ? recordingApi.action("stop") : recordingApi.toggle())}
    >
      {status ? <StopRegular fontSize={18} className="record-icon" /> : <RecordRegular fontSize={18} className="record-icon" />}
      <TileLabel text={status ? t("Stop") : t("Record")} />
    </button>
  );
}

/** While recording: the red dot, the time and Stop. */
function RecordingStrip() {
  const { t } = useI18n();
  const status = useRecordingStatus();
  if (!status) return null;
  return (
    <div className="watch-row">
      <span className="recording-dot" aria-hidden="true" />
      <Text size={200} className="ellipsis grow">
        {t("Recording · {0}", status.elapsed)}
      </Text>
      <Button size="small" onClick={() => void recordingApi.action("stop")}>
        {t("Stop")}
      </Button>
    </div>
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
      <TextNumberListLtrRegular fontSize={16} className={steps.active ? "accent" : "secondary"} />
      <Text size={200} className="ellipsis grow">
        {steps.active ? t("Steps: {0}", steps.steps.length) : t("Steps")}
      </Text>
      {steps.active ? (
        <>
          <Button size="small" appearance="subtle" onClick={() => void stepsApi.start()}>
            {t("Show")}
          </Button>
          <Button size="small" appearance="primary" disabled={steps.steps.length === 0} onClick={() => void stepsApi.requestFinish()}>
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
  // One folder is named: "Watching “Screenshots”".
  const enabled = overview.folders.filter((folder) => folder.enabled);
  const status =
    !overview.paused && enabled.length === 1 ? t("Watching “{0}”", enabled[0].name) : watchingStatus(overview, t, locale);
  return (
    <>
      <div className="watch-row">
        {overview.paused ? (
          <PauseCircleRegular fontSize={16} className="warning-icon" />
        ) : (
          <EyeRegular fontSize={16} className="accent" />
        )}
        <Text size={200} className="ellipsis grow" title={status}>
          {status}
          {counts.length > 0 && <span className="secondary"> · {counts.join(" · ")}</span>}
        </Text>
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
          onSubmit={dialogSubmit(() => {
            resolve(value);
          })}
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
          onSubmit={dialogSubmit(() => {
            resolve(value === "" ? null : value);
          })}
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

/** "Cloudflare R2 · personal": the provider and, where there is one, the
 * bucket. */
function destinationSubtitle(destination: DestinationConfig, t: ReturnType<typeof useI18n>["t"]) {
  const provider = destinationProviderName(destination, t);
  const bucket = destination.bucket?.trim();
  return bucket ? `${provider} · ${bucket}` : provider;
}

function DestinationPicker({ destinations }: { destinations: DestinationConfig[] }) {
  const { t } = useI18n();
  const current = defaultDestination(destinations);
  return (
    <Menu
      checkedValues={{ destination: current ? [current.id] : [] }}
      onCheckedValueChange={(_, data) => {
        const id = data.checkedItems[0];
        if (id) api.setDefaultDestination(id);
      }}
    >
      <MenuTrigger disableButtonEnhancement>
        <button type="button" className="destination-card-main" aria-label={t("Destination")}>
          <span className="destination-card-tile">{current ? <ProviderIcon destination={current} /> : <CloudRegular fontSize={18} />}</span>
          <span className="destination-card-text">
            <Text weight="semibold" className="ellipsis">
              {current ? current.name : t("No destination")}
            </Text>
            {current && (
              <Text size={200} className="secondary ellipsis">
                {destinationSubtitle(current, t)}
              </Text>
            )}
          </span>
          <ChevronUpDownRegular fontSize={16} className="secondary" />
        </button>
      </MenuTrigger>
      <MenuPopover>
        <MenuList>
          {destinations.map((destination) => (
            <MenuItemRadio key={destination.id} name="destination" value={destination.id}>
              {destinationLabel(destination, t)}
            </MenuItemRadio>
          ))}
          <MenuDivider />
          <MenuItem onClick={() => api.openWindow("settings")}>{t("Add Destination…")}</MenuItem>
        </MenuList>
      </MenuPopover>
    </Menu>
  );
}

/** The provider tile's icon: a cloud for object storage, a server for
 * WebDAV, SFTP and the like. */
function ProviderIcon({ destination }: { destination: DestinationConfig }) {
  const kind = destination.preset;
  if (kind === "webdav" || kind === "sftp" || kind === "ftp" || kind === "ftps" || kind === "scp") return <ServerRegular fontSize={18} />;
  if (kind === "localFolder") return <FolderRegular fontSize={18} />;
  if (kind === "customHTTP") return <GlobeRegular fontSize={18} />;
  return <CloudRegular fontSize={18} />;
}

/** One half of the card's lower row: an icon, the choice and a chevron. */
const ChoiceButton = forwardRef<
  HTMLButtonElement,
  { icon: ReactElement; label: string; shortLabel?: string; warning?: boolean } & ButtonHTMLAttributes<HTMLButtonElement>
>(function ChoiceButton({ icon, label, shortLabel, warning = false, className, ...props }, ref) {
  return (
    <button ref={ref} type="button" className={`choice-button ${warning ? "choice-warning" : ""} ${className ?? ""}`} {...props}>
      <span className="choice-icon">{icon}</span>
      <FitLabel label={label} shortLabel={shortLabel ?? label} />
      <ChevronDownRegular fontSize={12} className="secondary" />
    </button>
  );
});

/** The long label where it fits in its language, else the short one
 * ("Keep 7 days" / "7 days"), measured with the real font as the panel
 * resizes. Never two lines; the short one is cut with "…" if even it
 * doesn't fit. */
function FitLabel({ label, shortLabel }: { label: string; shortLabel: string }) {
  const box = useRef<HTMLSpanElement>(null);
  const probe = useRef<HTMLSpanElement>(null);
  const [fits, setFits] = useState(true);
  useLayoutEffect(() => {
    const container = box.current;
    const measure = probe.current;
    if (!container || !measure) return;
    const check = () => setFits(measure.offsetWidth <= container.clientWidth);
    check();
    const observer = new ResizeObserver(check);
    observer.observe(container);
    return () => observer.disconnect();
  }, [label]);
  return (
    <span ref={box} className="fit-label grow">
      <span ref={probe} className="fit-label-probe" aria-hidden>
        {label}
      </span>
      <span className="ellipsis">{fits ? label : shortLabel}</span>
    </span>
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
    <Menu
      checkedValues={{ deleteAfter: [String(days)] }}
      onCheckedValueChange={(_, data) => {
        const value = Number(data.checkedItems[0]);
        if (destination && available && !Number.isNaN(value)) api.setDestinationExpiry(destination.id, value);
      }}
    >
      <MenuTrigger disableButtonEnhancement>
        <ChoiceButton
          icon={<TimerRegular fontSize={14} />}
          label={days > 0 ? t("Keep {0}", durationLabel(days, t)) : t("Keep forever")}
          shortLabel={days > 0 ? durationLabel(days, t) : t("Forever")}
          warning={days > 0}
          aria-label={t("Delete after")}
          title={t("Delete after")}
        />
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
  );
}

/** Public URL or a temporary link, for the selected destination. */
function LinkPicker({ destination }: { destination: DestinationConfig | undefined }) {
  const { t } = useI18n();
  const current = destination?.temporaryLink ?? null;
  // Aktar Edge's 30 days and 1 year (docs/aktar-edge.md, E3).
  const edgeDays = edgeLinkDaysOf(destination);
  const currentLabel = edgeDays !== null ? edgeLinkLabel(edgeDays, t) : temporaryLinkLabel(current, t);
  return (
    <Menu
      checkedValues={{ link: [edgeDays !== null ? `edge${edgeDays}` : String(current ?? "")] }}
      onCheckedValueChange={(_, data) => {
        const value = data.checkedItems[0];
        if (!destination) return;
        if (value?.startsWith("edge")) api.setDestinationEdgeLink(destination.id, Number(value.slice(4)));
        else api.setDestinationLink(destination.id, value ? Number(value) : null);
      }}
    >
      <MenuTrigger disableButtonEnhancement>
        <ChoiceButton
          icon={<LinkRegular fontSize={14} />}
          label={current === null && edgeDays === null ? t("Public link") : t("Link: {0}", currentLabel)}
          shortLabel={current === null && edgeDays === null ? t("Public") : currentLabel}
          disabled={!destination}
          aria-label={t("Link")}
          title={t(
            "Copy the public URL after an upload, or a temporary link that stops working after this long. Temporary links also work for private buckets.",
          )}
        />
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
          {destination?.edge &&
            edgeLinkDays.map((days) => (
              <MenuItemRadio key={days} name="link" value={`edge${days}`}>
                {edgeLinkLabel(days, t)}
              </MenuItemRadio>
            ))}
        </MenuList>
      </MenuPopover>
    </Menu>
  );
}

const JobRow = memo(function JobRow({ job }: { job: Job }) {
  const { t } = useI18n();
  const reducedMotion = useReducedMotion();
  const state = job.state;
  const cancelLabel = job.linkCopied ? t("Cancel and take back the copied link") : t("Cancel");
  const busy = state.kind === "uploading" || state.kind === "converting";
  const percent = busy ? Math.round(state.progress * 100) : 0;
  let status: ReactElement;
  if (state.kind === "offline") {
    status = (
      <RowStatus tone="warning" icon={<WifiOffRegular fontSize={12} />} title={state.message}>
        {job.linkCopied ? t("Waiting for connection · link copied") : t("Waiting for a connection")}
      </RowStatus>
    );
  } else if (state.kind === "failed") {
    status = (
      <RowStatus tone="danger" icon={<WarningRegular fontSize={12} />} title={state.message}>
        {t("Failed · {0}", state.message)}
      </RowStatus>
    );
  } else if (state.kind === "uploading" && job.linkCopied && !job.downloading && !state.resuming) {
    status = (
      <RowStatus tone="accent" icon={<CheckmarkRegular fontSize={12} />}>
        {t("Link copied · uploading {0}%", percent)}
      </RowStatus>
    );
  } else if (state.kind === "uploading" && !job.downloading && !state.resuming) {
    status = <RowStatus>{t("Uploading · {0}%", percent)}</RowStatus>;
  } else if (state.kind === "waiting") {
    status = <RowStatus>{job.source ? t("Watched: {0}", job.source) : t("Waiting")}</RowStatus>;
  } else {
    status = <JobStatusLine job={job} />;
  }
  return (
    <div className={`recent-row ${busy || state.kind === "waiting" ? "recent-row-tall" : ""}`}>
      <div className="thumb thumb-icon panel-thumb">
        <FileIcon filename={job.filename} size={16} />
      </div>
      <div className="recent-text">
        <MiddleText className="recent-name" text={job.filename} />
        {status}
        {(busy || state.kind === "waiting") && (
          // Still while it waits: an endless animation for each waiting row
          // keeps the panel busy in a long queue.
          <ProgressBar
            thickness="medium"
            className="row-progress"
            value={!busy ? 0 : state.progress > 0 ? steppedProgress(state.progress, reducedMotion) : undefined}
          />
        )}
      </div>
      {(state.kind === "failed" || state.kind === "offline") && (
        <Button size="small" onClick={() => api.retryJob(job.id)}>
          {t("Retry")}
        </Button>
      )}
      {state.kind === "failed" ? (
        <Menu>
          <MenuTrigger disableButtonEnhancement>
            <Button size="small" appearance="subtle" icon={<MoreHorizontalRegular />} aria-label={t("More")} />
          </MenuTrigger>
          <MenuPopover>
            <MenuList>
              <MenuItem onClick={() => void api.copyText(state.message)}>{t("Copy Error")}</MenuItem>
              <MenuDivider />
              <MenuItem onClick={() => api.dismissJob(job.id)}>{t("Remove")}</MenuItem>
            </MenuList>
          </MenuPopover>
        </Menu>
      ) : (
        <Button
          size="small"
          appearance="subtle"
          icon={<DismissRegular />}
          aria-label={cancelLabel}
          title={cancelLabel}
          onClick={() => api.cancelJob(job.id)}
        />
      )}
    </div>
  );
});

/** A row's second line: an optional icon and the text, in one colour. */
function RowStatus({
  tone,
  icon,
  title,
  children,
}: {
  tone?: "accent" | "warning" | "danger" | "success";
  icon?: ReactElement;
  title?: string;
  children: ReactNode;
}) {
  return (
    <span className={`row-status ${tone ? `row-status-${tone}` : "secondary"}`} title={title ?? (typeof children === "string" ? children : undefined)}>
      {icon}
      <span className="ellipsis">{children}</span>
    </span>
  );
}

/** "Undo · 8s", counting down the 10 seconds Undo lasts (longer while the
 * upload's other files still go, so it stops at 0 then). */
function UndoLink({ onUndo }: { onUndo: () => void }) {
  const { t } = useI18n();
  const [shownAt] = useState(() => Date.now());
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, []);
  const left = Math.max(0, 10 - (now - shownAt) / 1000);
  return (
    <button
      type="button"
      className="undo-link"
      title={t("Delete this upload and its short link, and put back what was on the clipboard")}
      onClick={onUndo}
    >
      <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
        <circle cx="5" cy="5" r="4" className="undo-ring-track" />
        <circle cx="5" cy="5" r="4" className="undo-ring" strokeDasharray={`${(left / 10) * 25.13} 25.13`} transform="rotate(-90 5 5)" />
      </svg>
      {t("Undo · {0}s", Math.ceil(left))}
    </button>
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
  const [askingDate, setAskingDate] = useState(false);
  // Its own limited link (Upload with a Download Limit), asked again each
  // time the panel shows: once used up it no longer opens, so nothing here
  // copies, shows or opens it (docs/aktar-edge.md, E2).
  const [shown, setShown] = useState(0);
  useTauriEvent(events.panelShown, () => setShown((value) => value + 1));
  const usedUp = useOwnLinkUsedUp(record, destinations, shown);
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

  const linkItems: MenuEntry[] = [
    ...shortLinkMenu(record, destinations, t, onError, usedUp),
    ...(usedUp
      ? []
      : [
          { label: t("Copy Markdown"), onClick: () => copy("markdown") },
          { label: t("Copy HTML"), onClick: () => copy("html") },
          ...temporaryLinkMenu(record, destinations, t, onError, undefined, { onUntilDate: () => setAskingDate(true) }),
          { label: t("Show QR Code"), onClick: () => setShowingQr(true) },
        ]),
  ];
  const items: MenuEntry[] = [
    ...linkItems,
    ...(linkItems.length > 0 ? (["divider"] as MenuEntry[]) : []),
    ...(usedUp ? [] : [{ label: t("Open in Browser"), onClick: () => api.openUrl(recordLink(record)) }]),
    { label: t("Show in Library"), onClick: () => api.openWindow("library") },
    ...(canDeleteRemotely(destinationOf(record, destinations), record)
      ? (["divider", { label: t("Delete Remote File…"), destructive: true, onClick: () => setConfirmingDelete(true) }] as MenuEntry[])
      : []),
  ];

  return (
    <div className="recent-row">
      <Thumbnail record={record} size={36} />
      <div className="recent-text">
        {usedUp ? (
          <MiddleText className="recent-name" text={record.localFilename} />
        ) : (
          <button type="button" className="plain-button recent-name-button" onClick={() => copy("url")} title={t("Copy URL")}>
            <MiddleText className="recent-name" text={record.localFilename} />
          </button>
        )}
        {undoable ? (
          // Under the name, never in Copy's place: a click meant for Copy
          // mustn't delete the upload.
          <span className="inline-row recent-subtitle">
            <RowStatus tone="success" icon={<CheckmarkCircleRegular fontSize={12} />}>
              {t("Link copied")}
            </RowStatus>
            <UndoLink onUndo={() => api.undoUpload(record.id).catch((error) => onError(errorMessage(error)))} />
          </span>
        ) : (
          <span className="inline-row recent-subtitle">
            <Text size={100} className="secondary ellipsis mono recent-url">
              {withoutScheme(recordLink(record))}
            </Text>
            <ExpiryBadge expiresAt={record.expiresAt} />
          </span>
        )}
      </div>
      {usedUp ? (
        <Text size={200} className="secondary">
          {t("Used up")}
        </Text>
      ) : (
        <Button size="small" onClick={() => copy("url")}>
          {t("Copy")}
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
        message={deleteMessage(1, goesToTrash(record, destinations), t)}
        confirmLabel={t("Delete Remote File")}
        destructive
        onCancel={() => setConfirmingDelete(false)}
        onConfirm={deleteRemote}
      />
      <QrCodeDialog record={showingQr ? record : null} destinations={destinations} onClose={() => setShowingQr(false)} />
      <UntilDateDialog record={askingDate ? record : null} onClose={() => setAskingDate(false)} />
    </div>
  );
}
