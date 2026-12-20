import {
  Button,
  Input,
  MessageBar,
  MessageBarBody,
  MessageBarTitle,
  Menu,
  MenuItem,
  MenuList,
  MenuPopover,
  MenuTrigger,
  MenuDivider,
  Select,
  Tab,
  TabList,
  Text,
} from "@fluentui/react-components";
import {
  AddRegular,
  CircleFilled,
  CircleRegular,
  CodeRegular,
  CloudRegular,
  CopyRegular,
  EyeOffRegular,
  EyeRegular,
  GlobeRegular,
  InfoRegular,
  MoreHorizontalRegular,
  OpenRegular,
  PersonCircleRegular,
  PlugConnectedRegular,
  PuzzlePieceRegular,
  SettingsRegular,
  SparkleRegular,
  BugRegular,
  DrinkCoffeeRegular,
  WarningFilled,
  CloudAddRegular,
  QrCodeRegular,
  ArrowImportRegular,
  ArrowSyncRegular,
  RecordRegular,
  ScreenshotRegular,
  CameraRegular,
  GifRegular,
  ImageMultipleRegular,
  KeyboardRegular,
  LinkRegular,
  NumberSymbolSquareRegular,
  SearchRegular,
  ShieldLockRegular,
  SlideSettingsRegular,
  TextDescriptionRegular,
  VideoClipRegular,
} from "@fluentui/react-icons";
import { message } from "@tauri-apps/plugin-dialog";
import { useEffect, useState, type ReactElement } from "react";

import { CloudflareSetupDialog } from "../components/CloudflareSetupDialog";
import { ProviderGlyph, ProviderPickerDialog } from "../components/ProviderPicker";
import { ConfirmDialog } from "../components/Dialogs";
import { DestinationForm, fileKindLabel } from "../components/DestinationForm";
import { Card, CardRow, NavRow, SettingsNavigation, SettingsPage, SettingsSection, ToggleRow, type SettingsSubpage } from "../components/SettingsLayout";
import { ServiceImportDialog } from "../components/ServiceImportDialog";
import { ShareXImportDialog, type ImportSource } from "../components/ShareXImportDialog";
import { ShortcutRecorder } from "../components/ShortcutRecorder";
import { CaptureOptionsCard, CaptureToolsSection, SensitiveCheckSection, useCaptureTools } from "./settings/CaptureTools";
import { RecordingEffectsCard, RecordingGifCard, RecordingSection, RecordingVideoCard } from "./settings/Recording";
import { ImportDestinationDialog, ShareDestinationDialog, type ShareRequest } from "../components/TransferDialogs";
import { api, errorMessage, events, fileKinds, type AppShortcut, type CopiedLink, type DestinationConfig, type OutputMode, type ProviderPreset, type Settings, type TextFormat } from "../lib/api";
import { formatBytes, formatOutput, destinationProviderName, storageLocation } from "../lib/format";
import { useDestinations, useFlag, useLocalApi, useSettings, useTauriEvent, useTextIndexStatus, useUpdateStatus } from "../lib/hooks";
import { libraryApi, type OlderUploads } from "../lib/library";
import { transcriptsApi, useTranscripts } from "../lib/transcripts";
import { useI18n, websiteURL } from "../lib/i18n";
import { links } from "../lib/links";
import { sharex, type PrefilledUploader, type ShareXStatus } from "../lib/sharex";
import appIcon from "../../src-tauri/icons/128x128.png";
import { WatchedFoldersSettings } from "./settings/WatchedFolders";
import { SyncSettings } from "./settings/Sync";
import { ApiTokensSection } from "./settings/ApiTokens";
import { useSyncStatus } from "../lib/sync";
import { isLinux } from "../lib/platform";
import { layoutChoices } from "./library/layouts";

type TabName =
  | "destinations"
  | "screenshots"
  | "recording"
  | "shortcuts"
  | "uploads"
  | "watched"
  | "library"
  | "sync"
  | "privacy"
  | "general"
  | "integrations"
  | "about";

type Translate = ReturnType<typeof useI18n>["t"];

/** The sidebar below the Destinations card, in groups. */
const groups: { title: string; tabs: TabName[] }[] = [
  { title: "Capturing", tabs: ["screenshots", "recording", "shortcuts"] },
  { title: "Sharing", tabs: ["uploads", "watched"] },
  { title: "Your Data", tabs: ["library", "sync", "privacy"] },
  { title: "App", tabs: ["general", "integrations", "about"] },
];

const tabTitles: Record<TabName, string> = {
  destinations: "Destinations",
  screenshots: "Screenshots",
  recording: "Screen Recording",
  shortcuts: "Keyboard shortcuts",
  uploads: "Uploads & Links",
  watched: "Watched Folders",
  library: "Library",
  sync: "Sync",
  privacy: "Privacy & Security",
  general: "General",
  integrations: "Integrations",
  about: "About",
};

const tabIcons: Record<TabName, ReactElement> = {
  destinations: <CloudRegular />,
  screenshots: <ScreenshotRegular />,
  recording: <RecordRegular />,
  shortcuts: <KeyboardRegular />,
  uploads: <LinkRegular />,
  watched: <EyeRegular />,
  library: <ImageMultipleRegular />,
  sync: <ArrowSyncRegular />,
  privacy: <ShieldLockRegular />,
  general: <SettingsRegular />,
  integrations: <PuzzlePieceRegular />,
  about: <InfoRegular />,
};

/** What the sidebar search finds each page by: its settings, as keys of
 * the translations (looked up in the app's language). */
const searchKeys: Record<TabName, string[]> = {
  destinations: ["Add Destination", "Set Up Cloudflare R2…", "Import from ShareX", "Use For"],
  screenshots: ["Capture with", "After a capture", "Capture delay", "Keep captures for", "Copy text from screen", "Read QR code", "Start or finish steps", "Copy text as", "ShareX", "Flameshot"],
  recording: ["Video format", "Frame rate", "Quality", "Microphone", "Record system audio", "Webcam", "Show clicks", "Show keystrokes", "Upload while recording", "GIF", "Show the cursor"],
  shortcuts: ["Shortcuts", "Paste & upload from anywhere", "Capture and upload", "Record screen", "Undo the last upload", "Rename and upload clipboard"],
  uploads: ["Copied link format", "Format", "Markdown", "HTML", "Custom template", "Holding Shift copies", "Show notification after upload", "Close panel after upload", "Copy the link right away", "Reuse links for duplicate files", "Check shared links daily"],
  watched: ["Watched Folders"],
  library: ["Default view", "Search Text in Images", "Transcripts", "Thumbnails"],
  sync: ["History Sync", "Devices"],
  privacy: ["Check for sensitive info before uploading", "VirusTotal", "Requests"],
  general: ["App language", "Updates", "Launch at login", "Keep the panel ready"],
  integrations: ["Raycast", "Local API", "API Tokens", "Token", "Port"],
  about: ["Version", "Website", "Source Code"],
};

function tabMatches(tab: TabName, query: string, t: Translate) {
  const needle = query.trim().toLocaleLowerCase();
  if (!needle) return true;
  return [tabTitles[tab], ...searchKeys[tab]].some(
    (key) => t(key).toLocaleLowerCase().includes(needle) || key.toLocaleLowerCase().includes(needle),
  );
}

/** Which page each inner page belongs to, and what it says on top. */
const subpages: Record<SettingsSubpage, { parent: TabName; title: string; subtitle: string }> = {
  captureOptions: {
    parent: "screenshots",
    title: "Capture Options",
    subtitle: "How long Aktar waits before a capture, and how long captures stay on this PC.",
  },
  copyText: {
    parent: "screenshots",
    title: "Copy Text from Screen",
    subtitle: "Select an area and its text is copied, read on this PC. Nothing is uploaded.",
  },
  readQrCode: {
    parent: "screenshots",
    title: "Read QR Code",
    subtitle: "Select an area with a QR code in it. Aktar shows what it says, with Open Link for a web link and Copy. Nothing is uploaded.",
  },
  steps: {
    parent: "screenshots",
    title: "Step-by-Step Guides",
    subtitle: "Starts a step-by-step guide: every capture becomes a numbered step with a caption. Press it again to finish and upload the guide as one page.",
  },
  recordingVideo: { parent: "recording", title: "Video", subtitle: "How recordings are encoded, and when they go up." },
  recordingGif: { parent: "recording", title: "GIF", subtitle: "Frame rate, size and quality of GIFs made from a recording." },
  recordingEffects: {
    parent: "recording",
    title: "Webcam and Effects",
    subtitle: "Your camera, clicks, the cursor and the keys you press, drawn into the recording.",
  },
};

export default function SettingsWindow() {
  const { t, info } = useI18n();
  const [tab, setTab] = useState<TabName>("general");
  const [subpage, setSubpage] = useState<SettingsSubpage | null>(null);
  const [query, setQuery] = useState("");
  const [destinations] = useDestinations();
  const [watchPath, setWatchPath] = useState<string | null>(null);
  const [importLink, setImportLink] = useState<string | null>(null);
  const [shareXRequested, setShareXRequested] = useState(false);

  const show = (next: TabName) => {
    setTab(next);
    setSubpage(null);
  };

  // aktar://watch and File Explorer's "Watch with Aktar" open a tab (and
  // add a folder there), aktar://import opens the import with its link,
  // whether this window was open already or not.
  const takeRequest = () => {
    api
      .takeSettingsRequest()
      .then((request) => {
        if (request.tab === "watched") show("watched");
        if (request.watchPath) setWatchPath(request.watchPath);
        if (request.importLink) {
          show("destinations");
          setImportLink(request.importLink);
        }
        if (request.shareXImport) {
          show("destinations");
          setShareXRequested(true);
        }
      })
      .catch(() => {});
  };
  useEffect(takeRequest, []);
  useTauriEvent(events.settingsRequest, takeRequest);

  const searching = query.trim() !== "";
  const matches = (Object.keys(tabTitles) as TabName[]).filter((name) => tabMatches(name, query, t));
  // The first match opens as you type, as in Windows Settings.
  useEffect(() => {
    if (searching && matches.length > 0 && !matches.includes(tab)) show(matches[0]);
  }, [query]);

  const defaultDestination = destinations.find((destination) => destination.isDefault) ?? destinations[0];
  const tabList = (names: TabName[]) => (
    <TabList vertical selectedValue={tab} onTabSelect={(_, data) => show(data.value as TabName)}>
      {names.map((name) => (
        <Tab key={name} value={name} icon={tabIcons[name]}>
          {t(tabTitles[name])}
        </Tab>
      ))}
    </TabList>
  );

  const page = subpage ? subpages[subpage] : null;
  return (
    <div className="settings">
      <nav className="settings-nav">
        <Input
          className="settings-nav-search"
          contentBefore={<SearchRegular />}
          placeholder={t("Search")}
          aria-label={t("Search")}
          value={query}
          onChange={(_, data) => setQuery(data.value)}
          onKeyDown={(event) => event.key === "Escape" && setQuery("")}
        />
        <div className="settings-nav-groups">
          {searching ? (
            matches.length > 0 ? (
              tabList(matches)
            ) : (
              <Text className="secondary settings-nav-empty">{t("No Results")}</Text>
            )
          ) : (
            <>
              <button
                type="button"
                className="settings-nav-card"
                aria-current={tab === "destinations" ? "page" : undefined}
                onClick={() => show("destinations")}
              >
                <span className="settings-nav-card-icon">
                  <CloudRegular />
                </span>
                <span className="settings-nav-card-text">
                  <Text weight="semibold">{t("Destinations")}</Text>
                  <Text size={200} className="secondary">
                    {defaultDestination ? t("Default: {0}", defaultDestination.name) : t("No destinations yet")}
                  </Text>
                </span>
              </button>
              {groups.map((group) => (
                <div key={group.title}>
                  <Text size={200} weight="semibold" className="secondary settings-nav-group-title">
                    {t(group.title)}
                  </Text>
                  {tabList(group.tabs)}
                </div>
              ))}
            </>
          )}
        </div>
        <div className="spacer" />
        {info && (
          <Text size={100} className="secondary settings-nav-footer">
            Aktar {info.version}
          </Text>
        )}
      </nav>
      <main className="settings-main" key={`${tab}/${subpage ?? ""}`}>
        <SettingsNavigation.Provider value={setSubpage}>
          {subpage && page ? (
            <SettingsPage title={t(page.title)} subtitle={t(page.subtitle)} parent={{ title: t(tabTitles[page.parent]), onBack: () => setSubpage(null) }}>
              <SubpageContent page={subpage} />
            </SettingsPage>
          ) : (
            <>
              {tab === "destinations" && (
                <DestinationsSettings
                  importLink={importLink}
                  onImportLinkHandled={() => setImportLink(null)}
                  shareXRequested={shareXRequested}
                  onShareXHandled={() => setShareXRequested(false)}
                />
              )}
              {tab === "screenshots" && <ScreenshotsSettings />}
              {tab === "recording" && <RecordingSettings />}
              {tab === "shortcuts" && <ShortcutsSettings />}
              {tab === "uploads" && <UploadsSettings />}
              {tab === "watched" && <WatchedFoldersSettings pendingPath={watchPath} onPendingHandled={() => setWatchPath(null)} />}
              {tab === "library" && <LibrarySettings />}
              {tab === "sync" && <SyncSettings />}
              {tab === "privacy" && <PrivacySettings />}
              {tab === "general" && <GeneralSettings />}
              {tab === "integrations" && <IntegrationsSettings />}
              {tab === "about" && <AboutSettings />}
            </>
          )}
        </SettingsNavigation.Provider>
      </main>
    </div>
  );
}

/** "Use For" across destinations: where each kind of file goes when an
 * upload doesn't name a destination. "Everything else" is the default. */
function UseForSummary({ destinations }: { destinations: DestinationConfig[] }) {
  const { t } = useI18n();
  const fallback = destinations.find((destination) => destination.isDefault) ?? destinations[0];
  return (
    <SettingsSection title={t("Use For")}>
      <Card>
        {fileKinds.map((kind) => {
          const current = destinations.find((destination) => destination.useFor?.kinds?.includes(kind));
          return (
            <CardRow key={kind} title={fileKindLabel(kind, t)}>
              <Select
                value={current?.id ?? ""}
                onChange={(_, data) =>
                  api.setKindDestination(kind, data.value || null).catch((error) => message(errorMessage(error), { kind: "error" }))
                }
              >
                <option value="">{t("Default ({0})", fallback?.name ?? "")}</option>
                {destinations.map((destination) => (
                  <option key={destination.id} value={destination.id}>
                    {destination.name}
                  </option>
                ))}
              </Select>
            </CardRow>
          );
        })}
        <CardRow title={t("Everything else")}>
          <Select value={fallback?.id ?? ""} onChange={(_, data) => api.setDefaultDestination(data.value)}>
            {destinations.map((destination) => (
              <option key={destination.id} value={destination.id}>
                {destination.name}
              </option>
            ))}
          </Select>
        </CardRow>
      </Card>
      <Text size={200} className="secondary">
        {t("A rule picks the destination by file type. Extensions and each destination’s own shortcut are in its Advanced settings.")}
      </Text>
    </SettingsSection>
  );
}

// MARK: - Screenshots, Screen Recording and their inner pages

function ScreenshotsSettings() {
  const { t } = useI18n();
  const [settings] = useSettings();
  const captureTools = useCaptureTools();
  if (!settings) return null;
  return (
    <SettingsPage title={t("Screenshots")} subtitle={t("Which tool takes the screenshot, and what happens after.")}>
      <CaptureToolsSection settings={settings} tools={captureTools} />
      <SettingsSection title={t("More")}>
        <Card>
          {settings.captureTool === "aktar" && <NavRow page="captureOptions" icon={<SlideSettingsRegular />} title={t("Capture Options")} />}
          <NavRow page="copyText" icon={<TextDescriptionRegular />} title={t("Copy Text from Screen")} />
          <NavRow page="readQrCode" icon={<QrCodeRegular />} title={t("Read QR Code")} />
          <NavRow page="steps" icon={<NumberSymbolSquareRegular />} title={t("Step-by-Step Guides")} />
        </Card>
      </SettingsSection>
    </SettingsPage>
  );
}

function RecordingSettings() {
  const { t } = useI18n();
  return (
    <SettingsPage title={t("Screen Recording")} subtitle={t("Record an area, a window or the whole screen as a video or a GIF.")}>
      <RecordingSection />
      <SettingsSection title={t("More")}>
        <Card>
          <NavRow page="recordingVideo" icon={<VideoClipRegular />} title={t("Video")} />
          <NavRow page="recordingGif" icon={<GifRegular />} title="GIF" />
          <NavRow page="recordingEffects" icon={<CameraRegular />} title={t("Webcam and Effects")} />
        </Card>
      </SettingsSection>
    </SettingsPage>
  );
}

function SubpageContent({ page }: { page: SettingsSubpage }) {
  const { t } = useI18n();
  const [settings] = useSettings();
  if (!settings) return null;
  switch (page) {
    case "captureOptions":
      return <CaptureOptionsCard settings={settings} />;
    case "copyText":
      return (
        <>
          <ShortcutList settings={settings} actions={["copyText"]} />
          <Card>
            <CardRow
              title={t("Copy text as")}
              subtitle={t("Markdown keeps tables as tables. JSON has every piece of text with its place in the picture.")}
            >
              <Select value={settings.textFormat ?? "plain"} onChange={(_, data) => api.updateSettings({ textFormat: data.value as TextFormat })}>
                <option value="plain">{t("Plain Text")}</option>
                <option value="markdown">Markdown</option>
                <option value="json">JSON</option>
              </Select>
            </CardRow>
          </Card>
        </>
      );
    case "readQrCode":
      return <ShortcutList settings={settings} actions={["readQrCode"]} />;
    case "steps":
      return <ShortcutList settings={settings} actions={["steps"]} />;
    case "recordingVideo":
      return <RecordingVideoCard />;
    case "recordingGif":
      return <RecordingGifCard />;
    case "recordingEffects":
      return <RecordingEffectsCard />;
  }
}

// MARK: - Shortcuts

function ShortcutsSettings() {
  const { t, info } = useI18n();
  const [settings] = useSettings();
  if (!settings) return null;
  const sections: { title: string; actions: AppShortcut[] }[] = [
    { title: t("Uploads"), actions: ["upload", "uploadAndPaste", "rename", "undo"] },
    { title: t("Screenshots"), actions: ["capture", "captureAndPaste", "copyText", "readQrCode", "steps"] },
    { title: t("Screen Recording"), actions: ["record"] },
  ];
  return (
    <SettingsPage
      title={t("Keyboard shortcuts")}
      subtitle={
        info?.wayland
          ? t("Bind the commands below to keys in your system’s keyboard shortcut settings. The command goes to the running Aktar.")
          : t("Click a shortcut to record a new one, or press Delete to clear it. They work even when the panel is closed.")
      }
    >
      {sections.map((section) => (
        <SettingsSection key={section.title} title={section.title}>
          <ShortcutList settings={settings} actions={section.actions} />
        </SettingsSection>
      ))}
    </SettingsPage>
  );
}

/** Some of the app's shortcuts: recorders, or on Wayland the command to
 * bind for each. */
function ShortcutList({ settings, actions }: { settings: Settings; actions: AppShortcut[] }) {
  const { t, info } = useI18n();
  const captureTools = useCaptureTools();
  const [shortcutErrors, setShortcutErrors] = useState<Partial<Record<AppShortcut, string | null>>>({});
  const captureToolName = captureTools?.find((tool) => tool.id === settings.captureTool && tool.installed && tool.canStart && tool.id !== "system")?.name;
  const shown = appShortcuts(settings, t, captureToolName).filter(({ action }) => actions.includes(action));
  if (info?.wayland) return <WaylandShortcuts launchCommand={info.launchCommand ?? "aktar"} actions={shown} />;
  return (
    <Card>
      {shown.map(({ action, title, subtitle, value }) => (
        <CardRow key={action} title={actions.length === 1 ? t("Shortcut") : title} subtitle={actions.length === 1 ? undefined : subtitle}>
          <ShortcutRecorder
            value={value}
            error={shortcutErrors[action] ?? null}
            onChange={async (accelerator) => {
              try {
                await api.setActionShortcut(action, accelerator);
                setShortcutErrors((errors) => ({ ...errors, [action]: null }));
              } catch (error) {
                setShortcutErrors((errors) => ({ ...errors, [action]: errorMessage(error) }));
              }
            }}
          />
        </CardRow>
      ))}
    </Card>
  );
}

// MARK: - General

function GeneralSettings() {
  const { t, info, reload } = useI18n();
  const [settings] = useSettings();
  const [updateStatus] = useUpdateStatus();
  const [launchAtLogin, setLaunchAtLogin] = useState<boolean | null>(null);
  const [launchError, setLaunchError] = useState<string | null>(null);

  useEffect(() => {
    api.getLaunchAtLogin().then(setLaunchAtLogin).catch(() => setLaunchAtLogin(false));
  }, []);

  if (!settings) return null;
  const checking = updateStatus.kind === "checking" || updateStatus.kind === "downloading";
  const updateMode = !settings.autoCheckUpdates ? "off" : settings.autoInstallUpdates ? "install" : "check";

  return (
    <SettingsPage title={t("General")} subtitle={t("Control how the app behaves.")}>
      <SettingsSection title={t("App")}>
        <Card>
          <CardRow title={t("App language")} subtitle={isLinux ? t("Follows your system language unless you pick one here.") : t("Follows your Windows display language unless you pick one here.")}>
            <Select
              value={settings.language ?? ""}
              onChange={(_, data) => {
                api.setLanguage(data.value || null).then(reload, reload);
              }}
            >
              <option value="">{t("System Default")}</option>
              {info?.languages.map(([code, name]) => (
                <option key={code} value={code}>
                  {name}
                </option>
              ))}
            </Select>
          </CardRow>
          <ToggleRow
            title={t("Launch at login")}
            subtitle={t("Open the app automatically when you sign in")}
            checked={launchAtLogin ?? false}
            disabled={launchAtLogin === null}
            onChange={async (value) => {
              try {
                setLaunchAtLogin(await api.setLaunchAtLogin(value));
                setLaunchError(null);
              } catch (error) {
                setLaunchAtLogin(!value);
                setLaunchError(errorMessage(error));
              }
            }}
          />
          <ToggleRow
            title={t("Keep the panel ready")}
            subtitle={t("Opens the panel instantly, but keeps it in memory the whole time: about {0} MB more.", isLinux ? 250 : 130)}
            checked={settings.keepPanelReady ?? false}
            onChange={(value) => api.updateSettings({ keepPanelReady: value })}
          />
        </Card>
        {launchError && (
          <Text size={200} className="text-error">
            {launchError}
          </Text>
        )}
      </SettingsSection>

      {/* The Store (and a Linux package manager) updates its own packages. */}
      {info?.updatesItself && (
        <SettingsSection title={t("Updates")}>
          <Card>
            <CardRow title={t("Updates")} subtitle={info ? t("Version {0}", info.version) : undefined}>
              <Select
                value={updateMode}
                aria-label={t("Updates")}
                onChange={(_, data) =>
                  api.updateSettings({ autoCheckUpdates: data.value !== "off", autoInstallUpdates: data.value === "install" })
                }
              >
                <option value="install">{t("Install Automatically")}</option>
                <option value="check">{t("Only Check")}</option>
                <option value="off">{t("Off")}</option>
              </Select>
              <Button disabled={checking} onClick={() => api.checkForUpdates()}>
                {t("Check Now")}
              </Button>
            </CardRow>
          </Card>
        </SettingsSection>
      )}
    </SettingsPage>
  );
}

// MARK: - Library and Privacy & Security

function LibrarySettings() {
  const { t } = useI18n();
  const [settings] = useSettings();
  if (!settings) return null;
  return (
    <SettingsPage title={t("Library")} subtitle={t("How the Library opens, and what Aktar keeps on this PC to search and show your uploads.")}>
      <SettingsSection title={t("View")}>
        <Card>
          <CardRow title={t("Default view")} subtitle={t("The view a new Library window opens in. Each window remembers the view you pick there.")}>
            <Select value={settings.libraryView ?? "standard"} onChange={(_, data) => api.updateSettings({ libraryView: data.value === "standard" ? "" : data.value })}>
              {layoutChoices(t).map((choice) => (
                <option key={choice.value} value={choice.value}>
                  {choice.label}
                </option>
              ))}
            </Select>
          </CardRow>
        </Card>
      </SettingsSection>
      <TextInImagesSection settings={settings} />
      <TranscriptsSection />
      <ThumbnailsSection />
    </SettingsPage>
  );
}

function PrivacySettings() {
  const { t } = useI18n();
  const [settings] = useSettings();
  if (!settings) return null;
  return (
    <SettingsPage title={t("Privacy & Security")} subtitle={t("What Aktar checks before and after an upload.")}>
      <SensitiveCheckSection settings={settings} />
      <RequestsSection settings={settings} />
    </SettingsPage>
  );
}

/** The command line flag that runs each shortcut's action (`shell.rs`). */
const actionFlags: Record<AppShortcut, string> = {
  upload: "--upload-clipboard",
  uploadAndPaste: "--upload-and-paste",
  rename: "--rename",
  capture: "--capture",
  captureAndPaste: "--capture-and-paste",
  undo: "--undo",
  readQrCode: "--read-qr",
  copyText: "--copy-text",
  steps: "--steps",
  record: "--record",
};

/** Wayland has no global shortcuts for apps: each action as a command to
 * bind in the desktop's own keyboard settings. */
function WaylandShortcuts({ launchCommand, actions }: { launchCommand: string; actions: { action: AppShortcut; title: string }[] }) {
  const { t } = useI18n();
  const [copiedAction, setCopiedAction] = useState<AppShortcut | null>(null);
  const [openError, setOpenError] = useState<string | null>(null);
  return (
    <>
      <MessageBar intent="warning" layout="multiline">
        <MessageBarBody>
          <MessageBarTitle className="block-title">{t("Apps can’t set global shortcuts on Wayland")}</MessageBarTitle>
          <div>{t("Bind the commands below to keys in your system’s keyboard shortcut settings. The command goes to the running Aktar.")}</div>
          <div className="wayland-open">
            <Button
              size="small"
              icon={<OpenRegular />}
              onClick={() => api.openShortcutSettings().then(() => setOpenError(null), (error) => setOpenError(errorMessage(error)))}
            >
              {t("Open System Settings")}
            </Button>
            {openError && (
              <Text size={200} className="text-error">
                {openError}
              </Text>
            )}
          </div>
        </MessageBarBody>
      </MessageBar>
      <Card>
        {actions.map(({ action, title }) => {
          const command = `${launchCommand} ${actionFlags[action]}`;
          return (
            <CardRow key={action} title={title} subtitle={<span className="mono">{command}</span>}>
              <Button
                icon={<CopyRegular />}
                onClick={() =>
                  navigator.clipboard.writeText(command).then(() => {
                    setCopiedAction(action);
                    window.setTimeout(() => setCopiedAction((current) => (current === action ? null : current)), 1500);
                  })
                }
              >
                {copiedAction === action ? t("Copied") : t("Copy")}
              </Button>
            </CardRow>
          );
        })}
      </Card>
    </>
  );
}

/** The app's shortcuts. All but the first are unset until the user
 * records one. */
function appShortcuts(settings: Settings, t: ReturnType<typeof useI18n>["t"], captureTool?: string) {
  return [
    {
      action: "upload" as const,
      title: t("Paste & upload from anywhere"),
      subtitle: t(
        "Uploads what’s on the clipboard: a file, an image, text, or the file a copied link points to. Works even when the panel is closed. Click to record, or press Delete to clear it.",
      ),
      value: settings.shortcut,
    },
    {
      action: "uploadAndPaste" as const,
      title: t("Upload clipboard and paste the link"),
      subtitle: t("The same, then pastes the link where you’re typing, ready for GitHub, Slack or Linear."),
      value: settings.pasteShortcut,
    },
    {
      action: "rename" as const,
      title: t("Rename and upload clipboard"),
      subtitle: t("Asks for the upload’s name first. The extension stays."),
      value: settings.renameShortcut,
    },
    {
      action: "capture" as const,
      title: t("Capture and upload"),
      subtitle: captureTool
        ? t("Opens {0}: pick an area and edit it there. What it hands back is uploaded and its link copied.", captureTool)
        : isLinux
        ? t("Opens your desktop’s screenshot tool: pick an area, a window or the whole screen. The screenshot is uploaded and its link copied.")
        : t("Opens Windows’ snipping bar: pick an area, a window or the whole screen. The screenshot is uploaded and its link copied."),
      value: settings.captureShortcut,
    },
    {
      action: "captureAndPaste" as const,
      title: t("Capture, upload and paste the link"),
      subtitle: t("The same, then pastes the link where you were typing."),
      value: settings.capturePasteShortcut,
    },
    {
      action: "undo" as const,
      title: t("Undo the last upload"),
      subtitle: t(
        "For 10 seconds after an upload: deletes the file and its short link, and puts back what was on the clipboard. The upload’s notification has Undo too.",
      ),
      value: settings.undoShortcut,
    },
    {
      action: "copyText" as const,
      title: t("Copy text from screen"),
      subtitle: t("Select an area and its text is copied, read on this PC. Nothing is uploaded."),
      value: settings.copyTextShortcut ?? null,
    },
    {
      action: "readQrCode" as const,
      title: t("Read QR code"),
      subtitle: t("Select an area with a QR code in it. Aktar shows what it says, with Open Link for a web link and Copy. Nothing is uploaded."),
      value: settings.readQrShortcut ?? null,
    },
    {
      action: "steps" as const,
      title: t("Start or finish steps"),
      subtitle: t("Starts a step-by-step guide: every capture becomes a numbered step with a caption. Press it again to finish and upload the guide as one page."),
      value: settings.stepsShortcut ?? null,
    },
    {
      action: "record" as const,
      title: t("Record screen"),
      subtitle: t("Pick an area, a window or the whole screen and record it as an MP4. Press it again to stop."),
      value: settings.recordShortcut ?? null,
    },
  ];
}

/** Search Text in Images (the Mac repo's docs/library.md, part 5): the
 * setting, how many images are indexed, Index Older Uploads, Rebuild and
 * Clear. */
/** Settings > General > Requests: received files checked with VirusTotal
 * (docs/share-pages.md, "Checking received files"). Only each file's
 * SHA-256 is sent; the key stays in the credential store. */
function RequestsSection({ settings }: { settings: Settings }) {
  const { t } = useI18n();
  const [hasKey, setHasKey] = useState<boolean | null>(null);
  const [key, setKey] = useState("");
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.hasVirusTotalKey().then(setHasKey).catch(() => setHasKey(false));
  }, []);
  const saveKey = (value: string) => {
    setError(null);
    api
      .setVirusTotalKey(value)
      .then(() => {
        setHasKey(value.trim() !== "");
        setKey("");
      })
      .catch((failure) => setError(errorMessage(failure)));
  };
  const enabled = settings.checkReceivedWithVirusTotal ?? false;
  return (
    <SettingsSection title={t("Requests")}>
      <Card>
        <ToggleRow
          title={t("Check Received Files with VirusTotal")}
          subtitle={t("Looks up each file a request receives by its SHA-256; the file itself is never sent. A file flagged by any engine is deleted. Files whose type doesn’t match their extension are always refused when a request asks for file types.")}
          checked={enabled}
          onChange={(value) => api.updateSettings({ checkReceivedWithVirusTotal: value })}
        />
        {enabled && (
          <CardRow
            title={t("VirusTotal API Key")}
            subtitle={error ?? (hasKey ? t("Saved on this device.") : t("Without a key, files aren’t looked up."))}
          >
            <div className="inline-row">
              <Input
                type="password"
                value={key}
                placeholder={hasKey ? "••••••••" : t("API key")}
                spellCheck={false}
                onChange={(_, data) => setKey(data.value)}
              />
              <Button disabled={key.trim() === ""} onClick={() => saveKey(key)}>
                {t("Save")}
              </Button>
              {hasKey && <Button onClick={() => saveKey("")}>{t("Remove")}</Button>}
            </div>
          </CardRow>
        )}
      </Card>
    </SettingsSection>
  );
}

function TextInImagesSection({ settings }: { settings: Settings }) {
  const { t, locale } = useI18n();
  const [status] = useTextIndexStatus();
  const [older, setOlder] = useState<OlderUploads | null>(null);
  const [confirming, setConfirming] = useState<"rebuild" | "clear" | null>(null);
  const enabled = settings.searchTextInImages ?? true;
  return (
    <SettingsSection title={t("Text in images")}>
      <Card>
        <ToggleRow
          title={t("Search Text in Images")}
          subtitle={t("Reads the text in images you upload, on this device, so search finds them. The text never leaves this device.")}
          checked={enabled}
          onChange={(value) => api.updateSettings({ searchTextInImages: value })}
        />
        <CardRow
          title={status ? t("{0} images indexed", status.indexed.toLocaleString(locale)) : "\u00a0"}
          subtitle={
            status?.unavailable ??
            (status && status.pending > 0
              ? status.pausedForPower
                ? t("{0} waiting, paused to save power", status.pending.toLocaleString(locale))
                : enabled
                  ? t("{0} waiting", status.pending.toLocaleString(locale))
                  : t("{0} waiting, paused while the setting is off", status.pending.toLocaleString(locale))
              : "\u00a0")
          }
        >
          <span className="button-row">
            <Button onClick={() => void libraryApi.olderUploads().then(setOlder)}>{t("Index Older Uploads…")}</Button>
            <Button onClick={() => setConfirming("rebuild")}>{t("Rebuild Index")}</Button>
            <Button disabled={!status || status.indexed + status.pending === 0} onClick={() => setConfirming("clear")}>
              {t("Clear Index")}
            </Button>
          </span>
        </CardRow>
      </Card>
      <ConfirmDialog
        open={older !== null}
        title={t("Index older uploads?")}
        message={
          older && older.count > 0
            ? t("{0} images, about {1} to download. Each is read on this PC, then dropped.", older.count.toLocaleString(locale), formatBytes(older.bytes, locale))
            : t("All your images are indexed or queued.")
        }
        confirmLabel={t("Index")}
        onCancel={() => setOlder(null)}
        onConfirm={() => {
          setOlder(null);
          void libraryApi.indexOlder();
        }}
      />
      <ConfirmDialog
        open={confirming !== null}
        title={confirming === "clear" ? t("Clear the index?") : t("Rebuild the index?")}
        message={
          confirming === "clear"
            ? t("The text found in your images is deleted from this PC. Search won’t find it until the images are read again.")
            : t("Every image upload that still exists is read again, downloading it from its destination.")
        }
        confirmLabel={confirming === "clear" ? t("Clear Index") : t("Rebuild Index")}
        destructive={confirming === "clear"}
        onCancel={() => setConfirming(null)}
        onConfirm={() => {
          const action = confirming;
          setConfirming(null);
          void (action === "clear" ? libraryApi.clearIndex() : libraryApi.rebuildIndex());
        }}
      />
    </SettingsSection>
  );
}

/** Local transcripts (the Mac repo's docs/local-transcripts.md): off by
 * default; on downloads the speech model first, with progress and Cancel. */
function TranscriptsSection() {
  const { t, locale } = useI18n();
  const state = useTranscripts();
  if (!state?.available) return null;
  const downloading = state.downloading;
  const running = Object.values(state.jobs).find((progress) => progress !== null);
  const waiting = Object.keys(state.jobs).length;
  const languageOptions: [string, string][] = [["", t("Automatic")], ...state.languages];
  return (
    <SettingsSection title={t("Transcripts")}>
      <Card>
        <ToggleRow
          title={t("Transcribe videos on this device")}
          subtitle={t(
            "Aktar makes captions for videos and audio on this device. Nothing is sent anywhere. The speech model is downloaded once (about 150 MB) when you turn this on.",
          )}
          checked={state.enabled || downloading !== null}
          onChange={(value) => void transcriptsApi.setEnabled(value)}
        />
        {downloading && (
          <CardRow
            title={t("Getting the speech model ready…")}
            subtitle={t("{0} of {1}", formatBytes(downloading[0], locale), formatBytes(downloading[1], locale))}
          >
            <span className="button-row">
              <progress className="transcripts-progress" value={downloading[0]} max={downloading[1]} />
              <Button onClick={() => void transcriptsApi.cancelDownload()}>{t("Cancel")}</Button>
            </span>
          </CardRow>
        )}
        {state.downloadError && !downloading && <CardRow title={t("The speech model didn’t download")} subtitle={state.downloadError} />}
        <CardRow title={t("Language")} subtitle={t("Automatic finds the language of each file.")}>
          <Select
            value={state.language ?? ""}
            onChange={(_, data) => void api.updateSettings({ transcriptLanguage: data.value })}
            aria-label={t("Language")}
          >
            {languageOptions.map(([code, name]) => (
              <option key={code} value={code}>
                {name}
              </option>
            ))}
          </Select>
        </CardRow>
        {waiting > 0 && (
          <CardRow
            title={running !== undefined ? `${t("Transcribing…")} ${Math.round((running ?? 0) * 100)}%` : t("Waiting to transcribe")}
            subtitle={t("{0} waiting to be transcribed", (running !== undefined ? waiting - 1 : waiting).toLocaleString(locale))}
          >
            <Button onClick={() => Object.keys(state.jobs).forEach((id) => void transcriptsApi.cancel(id))}>{t("Cancel")}</Button>
          </CardRow>
        )}
        {!state.ffmpeg && (
          <CardRow title="ffmpeg" subtitle={t("Some formats, like Opus, are read with ffmpeg. Install it and Aktar finds it on PATH.")} />
        )}
        {state.modelReady && (
          <CardRow title={t("Speech model")} subtitle={formatBytes(148_000_000, locale)}>
            <Button onClick={() => void transcriptsApi.removeModel()}>{t("Remove")}</Button>
          </CardRow>
        )}
      </Card>
    </SettingsSection>
  );
}

/** How much space thumbnails take on this PC, and Clear. */
function ThumbnailsSection() {
  const { t, locale } = useI18n();
  const [usage, setUsage] = useState<number | null>(null);
  const [isConfirming, setIsConfirming] = useState(false);
  const measure = () => api.thumbnailUsage().then(setUsage).catch(() => {});
  useEffect(() => {
    measure();
  }, []);
  useTauriEvent(events.historyChanged, measure);

  return (
    <SettingsSection title={t("Thumbnails")}>
      <Card>
        <CardRow title={t("Thumbnails on this PC")} subtitle={usage === null ? "\u00a0" : formatBytes(usage, locale)}>
          <Button disabled={usage === 0} onClick={() => setIsConfirming(true)}>
            {t("Clear…")}
          </Button>
        </CardRow>
      </Card>
      <ConfirmDialog
        open={isConfirming}
        title={t("Clear thumbnails on this PC?")}
        message={t(
          "Thumbnails are made again when they’re shown, which can mean downloading files up to 25 MB. Thumbnails saved in buckets aren’t affected. To stop making them, turn Thumbnails off for a destination.",
        )}
        confirmLabel={t("Clear Thumbnails")}
        destructive
        onConfirm={async () => {
          setIsConfirming(false);
          await api.clearThumbnails().catch(() => {});
          measure();
        }}
        onCancel={() => setIsConfirming(false)}
      />
    </SettingsSection>
  );
}

// MARK: - Destinations

function DestinationsSettings({
  importLink,
  onImportLinkHandled,
  shareXRequested,
  onShareXHandled,
}: {
  /** From aktar://import: opens the import with the link filled in. */
  importLink: string | null;
  onImportLinkHandled: () => void;
  /** From the panel's offer: opens Import from ShareX. */
  shareXRequested: boolean;
  onShareXHandled: () => void;
}) {
  const { t } = useI18n();
  const [destinations] = useDestinations();
  const [editing, setEditing] = useState<DestinationConfig | null>(null);
  const [formOpen, setFormOpen] = useState(false);
  /** "Add Destination": the provider grid, then the form for the pick. */
  const [pickerOpen, setPickerOpen] = useState(false);
  const [pickedPreset, setPickedPreset] = useState<ProviderPreset | null>(null);
  /** A new destination filled in from an uploader file. */
  const [prefilled, setPrefilled] = useState<PrefilledUploader | null>(null);
  const [removing, setRemoving] = useState<DestinationConfig | null>(null);
  const [syncStatus] = useSyncStatus();
  const [sharing, setSharing] = useState<ShareRequest | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [cloudflareOpen, setCloudflareOpen] = useState(false);
  const [pendingImportLink, setPendingImportLink] = useState<string | null>(null);
  const [shareX, setShareX] = useState<ShareXStatus | null>(null);
  /** Import from ShareX (its folder or a picked file), or another app's
   * uploaders: the same review. */
  const [shareXImport, setShareXImport] = useState<ImportSource | null>(null);
  /** Import from Another Service (Aktar Edge, N4). */
  const [serviceImportOpen, setServiceImportOpen] = useState(false);
  /** PicGo or PicList settings are on this computer. */
  const [hasPicGo, setHasPicGo] = useState(false);

  useEffect(() => {
    sharex
      .status()
      .then(setShareX)
      .catch(() => setShareX(null));
    sharex
      .hasPicGo()
      .then(setHasPicGo)
      .catch(() => setHasPicGo(false));
  }, []);

  useEffect(() => {
    if (!shareXRequested) return;
    setShareXImport("sharex");
    onShareXHandled();
  }, [shareXRequested]);

  const openShareXImport = () => setShareXImport(shareX?.hasSettings ? "sharex" : "sharexFile");
  const shareXButton = (
    <>
      <Button icon={<ArrowImportRegular />} onClick={openShareXImport}>
        {t("Import from ShareX")}
      </Button>
      <Button icon={<ArrowImportRegular />} onClick={() => setShareXImport("uploaderFile")}>
        {t("Import Uploader File…")}
      </Button>
      {hasPicGo && (
        <Button icon={<ArrowImportRegular />} onClick={() => setShareXImport("picgo")}>
          {t("Import from PicGo or PicList")}
        </Button>
      )}
    </>
  );
  const shareXFound = shareX?.hasSettings && shareX.folder && (
    <Text size={200} className="secondary break">
      {t("ShareX settings found in {0}", shareX.folder)}
    </Text>
  );

  useEffect(() => {
    if (!importLink) return;
    setPendingImportLink(importLink);
    setImportOpen(true);
    onImportLinkHandled();
  }, [importLink]);

  const openForm = (destination: DestinationConfig | null) => {
    setEditing(destination);
    setPrefilled(null);
    setPickedPreset(null);
    setFormOpen(true);
  };

  const openImport = () => {
    setPendingImportLink(null);
    setImportOpen(true);
  };

  // The keys come from Credential Manager; without them it fails like
  // Duplicate does.
  const share = (destination: DestinationConfig, includeSync = false) =>
    api
      .createTransfer(destination.id, includeSync)
      .then((transfer) =>
        setSharing({
          ...transfer,
          name: destination.name,
          destinationId: destination.id,
          // Include History Sync is offered for the sync destination only.
          syncOffered: syncStatus.enabled && !syncStatus.pause && syncStatus.destinationId === destination.id,
          includeSync,
        }),
      )
      .catch((error) => message(errorMessage(error), { kind: "error" }));

  return (
    <SettingsPage title={t("Destinations")} subtitle={t("Manage where your files are uploaded.")}>
      {destinations.length === 0 ? (
        <div className="empty-state">
          <CloudAddRegular fontSize={36} className="secondary" />
          <Text weight="semibold" size={400}>
            {t("No destinations yet")}
          </Text>
          <Text className="secondary pre-line" align="center">
            {t("Connect an S3-compatible storage provider\nto start uploading files.")}
          </Text>
          <Button appearance="primary" icon={<CloudRegular />} onClick={() => setCloudflareOpen(true)}>
            {t("Set Up Cloudflare R2…")}
          </Button>
          <Text size={200} className="secondary">
            {t("Free up to 10 GB, set up in a minute")}
          </Text>
          <div className="inline-row wrap-buttons">
            <Button icon={<AddRegular />} onClick={() => setPickerOpen(true)}>
              {t("Add Destination")}
            </Button>
            <Button icon={<QrCodeRegular />} onClick={openImport}>
              {t("Import from Another Device…")}
            </Button>
            {shareXButton}
          </div>
          {shareXFound}
        </div>
      ) : (
        <>
          <SettingsSection title={t("Upload destinations")}>
            <Card>
              {destinations.map((destination) => (
                <CardRow
                  key={destination.id}
                  icon={
                    <span className={destination.preset === "cloudflareR2" ? "r2-tile" : "provider-tile-icon"}>
                      <ProviderGlyph preset={destination.preset} />
                    </span>
                  }
                  title={destination.name}
                  subtitle={`${destinationProviderName(destination, t)} · ${storageLocation(destination)}`}
                >
                  {destination.isDefault && <span className="default-badge">{t("Default")}</span>}
                  <Menu>
                    <MenuTrigger disableButtonEnhancement>
                      <Button appearance="subtle" icon={<MoreHorizontalRegular />} aria-label={t("More")} />
                    </MenuTrigger>
                    <MenuPopover>
                      <MenuList>
                        <MenuItem onClick={() => openForm(destination)}>{t("Edit")}</MenuItem>
                        {!destination.isDefault && (
                          <MenuItem onClick={() => api.setDefaultDestination(destination.id)}>{t("Set as Default")}</MenuItem>
                        )}
                        <MenuItem
                          onClick={() =>
                            api
                              .duplicateDestination(destination.id)
                              .then(openForm)
                              .catch((error) => message(errorMessage(error), { kind: "error" }))
                          }
                        >
                          {t("Duplicate")}
                        </MenuItem>
                        {destination.preset === "localFolder" ? (
                          // Its folder means nothing on another device.
                          <MenuItem disabled title={t("A folder destination stays on this computer.")}>
                            {t("Share to Another Device…")}
                          </MenuItem>
                        ) : (
                          <MenuItem onClick={() => share(destination)}>{t("Share to Another Device…")}</MenuItem>
                        )}
                        <MenuDivider />
                        <MenuItem className="menu-destructive" onClick={() => setRemoving(destination)}>
                          {t("Remove")}
                        </MenuItem>
                      </MenuList>
                    </MenuPopover>
                  </Menu>
                </CardRow>
              ))}
            </Card>
          </SettingsSection>
          <div className="inline-row wrap-buttons">
            <Button icon={<AddRegular />} onClick={() => setPickerOpen(true)}>
              {t("Add Destination")}
            </Button>
            <Button icon={<CloudRegular />} onClick={() => setCloudflareOpen(true)}>
              {t("Set Up Cloudflare R2…")}
            </Button>
            <Button icon={<QrCodeRegular />} onClick={openImport}>
              {t("Import from Another Device…")}
            </Button>
            {shareXButton}
            <Button icon={<ArrowImportRegular />} onClick={() => setServiceImportOpen(true)}>
              {t("Import from Another Service…")}
            </Button>
          </div>
          {shareXFound}
          {destinations.length > 1 && <UseForSummary destinations={destinations} />}
        </>
      )}

      <DestinationForm
        open={formOpen}
        existing={editing}
        prefilled={prefilled}
        initialPreset={pickedPreset}
        onCancel={() => setFormOpen(false)}
        onSaved={() => setFormOpen(false)}
      />
      <ProviderPickerDialog
        open={pickerOpen}
        allowsImport
        onCancel={() => setPickerOpen(false)}
        onPick={(pick) => {
          setPickerOpen(false);
          if (pick.kind === "quickR2") setCloudflareOpen(true);
          else if (pick.kind === "importFile") setShareXImport("uploaderFile");
          else {
            setEditing(null);
            setPrefilled(null);
            setPickedPreset(pick.preset);
            setFormOpen(true);
          }
        }}
      />
      <ShareDestinationDialog
        share={sharing}
        onClose={() => setSharing(null)}
        onIncludeSync={(include) => {
          const destination = destinations.find((candidate) => candidate.id === sharing?.destinationId);
          if (destination) share(destination, include);
        }}
      />
      <ShareXImportDialog
        open={shareXImport !== null}
        source={shareXImport ?? "sharex"}
        onClose={() => setShareXImport(null)}
        onPrefill={(filled) => {
          setShareXImport(null);
          setEditing(null);
          setPickedPreset(null);
          setPrefilled(filled);
          setFormOpen(true);
        }}
      />
      <ServiceImportDialog open={serviceImportOpen} destinations={destinations} onClose={() => setServiceImportOpen(false)} />
      <ImportDestinationDialog
        open={importOpen}
        initialLink={pendingImportLink}
        onClose={() => setImportOpen(false)}
        onDone={() => setImportOpen(false)}
        onEdit={(destination) => {
          setImportOpen(false);
          openForm(destination);
        }}
      />
      <CloudflareSetupDialog
        open={cloudflareOpen}
        onClose={() => setCloudflareOpen(false)}
        onDone={() => setCloudflareOpen(false)}
        onEdit={(destination) => {
          setCloudflareOpen(false);
          openForm(destination);
        }}
      />
      <ConfirmDialog
        open={removing !== null}
        title={t("Remove “{0}”?", removing?.name ?? "")}
        message={
          removing && syncStatus.enabled && syncStatus.destinationId === removing.id
            ? `${t("{0} holds History Sync. Deleting it turns sync off on this device.", removing.name)} ${t("Aktar forgets this destination and its keys. Files already in the bucket aren’t touched.")}`
            : t("Aktar forgets this destination and its keys. Files already in the bucket aren’t touched.")
        }
        confirmLabel={t("Remove")}
        destructive
        onCancel={() => setRemoving(null)}
        onConfirm={() => {
          // Removing can't fail on the Rust side; the list refreshes on its own.
          if (removing) api.removeDestination(removing.id).catch(() => {});
          setRemoving(null);
        }}
      />
    </SettingsPage>
  );
}

// MARK: - Output

function UploadsSettings() {
  const { t } = useI18n();
  const [settings] = useSettings();
  const [template, setTemplate] = useState<string | null>(null);

  useEffect(() => {
    if (settings && template === null) setTemplate(settings.customTemplate);
  }, [settings, template]);

  if (!settings) return null;

  const modes: { mode: OutputMode; title: string }[] = [
    { mode: "url", title: "URL" },
    { mode: "markdown", title: "Markdown" },
    { mode: "html", title: "HTML" },
    { mode: "custom", title: t("Custom") },
  ];
  const saveTemplate = (next: string) => api.updateSettings({ customTemplate: next });
  const preview = formatOutput(
    "https://cdn.example.com/2026/12/k3f9a2.png",
    settings.outputMode,
    "launch-hero.png",
    template ?? settings.customTemplate,
    "image/png",
  );

  return (
    <SettingsPage title={t("Uploads & Links")} subtitle={t("Choose what is copied after an upload.")}>
      <SettingsSection title={t("Copied link format")}>
        <Card>
          <CardRow title={t("Format")} subtitle={t("What lands on the clipboard after each upload")}>
            <TabList
              size="small"
              appearance="subtle"
              className="segmented"
              selectedValue={settings.outputMode}
              onTabSelect={(_, data) => api.updateSettings({ outputMode: data.value as OutputMode })}
            >
              {modes.map((option) => (
                <Tab key={option.mode} value={option.mode}>
                  {option.title}
                </Tab>
              ))}
            </TabList>
          </CardRow>
        </Card>
      </SettingsSection>
      {settings.outputMode === "custom" && (
        <SettingsSection title={t("Custom template")}>
          <Input
            className="mono"
            aria-label={t("Template")}
            value={template ?? ""}
            onChange={(_, data) => setTemplate(data.value)}
            onBlur={() => template !== null && saveTemplate(template)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && template !== null) saveTemplate(template);
            }}
          />
          <div className="inline-row wrap-buttons">
            <Text size={200} className="secondary">
              {t("Insert")}
            </Text>
            {["{url}", "{shortUrl}", "{file}", "{name}", "{ext}"].map((variable) => (
              <Button
                key={variable}
                size="small"
                className="mono"
                onClick={() => {
                  const next = (template ?? "") + variable;
                  setTemplate(next);
                  saveTemplate(next);
                }}
              >
                {variable}
              </Button>
            ))}
          </div>
          <Text size={200} className="secondary">
            {t("Also {longUrl} and {filename}. With a share page, {url} is the page and {file} the file itself.")}
          </Text>
        </SettingsSection>
      )}
      <SettingsSection title={t("Preview")}>
        <div className="output-preview mono">{preview}</div>
      </SettingsSection>
      <SettingsSection title={t("After an upload")}>
        <Card>
          <ToggleRow
            title={t("Copy the link right away")}
            subtitle={t(
              "Copies the link as soon as Aktar knows where the file goes, before the upload finishes, so even a large video doesn’t keep you waiting. The link works once the upload is done. Offline, it waits and uploads when you’re back online.",
            )}
            checked={settings.copyLinkRightAway}
            onChange={(value) => api.updateSettings({ copyLinkRightAway: value })}
          />
          <CardRow
            title={t("Holding Shift copies")}
            subtitle={t("Hold Shift while dropping, pasting or choosing files to copy this link instead of the destination’s Link to copy, without a short link.")}
          >
            <Select value={settings.shiftCopiedLink ?? "file"} onChange={(_, data) => api.updateSettings({ shiftCopiedLink: data.value as CopiedLink })}>
              <option value="file">{t("Direct File Link")}</option>
              <option value="page">{t("Page Link")}</option>
              <option value="best">{t("Nothing Different")}</option>
            </Select>
          </CardRow>
          <ToggleRow
            title={t("Show notification after upload")}
            subtitle={t("Notify me when an upload completes")}
            checked={settings.showNotification}
            onChange={(value) => api.updateSettings({ showNotification: value })}
          />
          <ToggleRow
            title={t("Close panel after upload")}
            subtitle={t("Automatically close after a successful upload")}
            checked={settings.closePanelAfterUpload}
            onChange={(value) => api.updateSettings({ closePanelAfterUpload: value })}
          />
        </Card>
      </SettingsSection>
      <SettingsSection title={t("Links")}>
        <Card>
          <ToggleRow
            title={t("Reuse links for duplicate files")}
            subtitle={t(
              "When a file you already uploaded to the same destination comes up again, Aktar copies its existing link instead of uploading it again.",
            )}
            checked={settings.reuseDuplicateLinks}
            onChange={(value) => api.updateSettings({ reuseDuplicateLinks: value })}
          />
          <ToggleRow
            title={t("Check shared links daily")}
            subtitle={t("Once a day, Aktar asks each link of the last 90 days whether it still works, and tells you when one stopped. Only the links themselves are contacted.")}
            checked={settings.checkLinksDaily ?? true}
            onChange={(value) => api.updateSettings({ checkLinksDaily: value })}
          />
        </Card>
      </SettingsSection>
    </SettingsPage>
  );
}

// MARK: - Integrations

function IntegrationsSettings() {
  const { t, language } = useI18n();
  const [state] = useLocalApi();
  const [port, setPort] = useState("");
  const [tokenVisible, setTokenVisible] = useState(false);
  const [copied, flashCopied] = useFlag();
  const [portError, setPortError] = useState<string | null>(null);

  useEffect(() => {
    if (state) setPort(String(state.port));
  }, [state?.port]);

  if (!state) return null;

  const applyPort = async () => {
    const value = Number.parseInt(port.trim(), 10);
    if (!Number.isInteger(value) || value < 1024 || value > 65535) {
      setPort(String(state.port));
      setPortError(t("The port must be a number between 1024 and 65535."));
      return;
    }
    setPortError(null);
    try {
      await api.setLocalApiPort(value);
    } catch (error) {
      setPortError(errorMessage(error));
    }
  };

  const status = (() => {
    switch (state.status.kind) {
      case "off":
        return (
          <span className="status">
            <CircleRegular /> {t("Off")}
          </span>
        );
      case "starting":
        return <span className="status">{t("Starting…")}</span>;
      case "running":
        return (
          <span className="status">
            <CircleFilled className="text-success" /> 127.0.0.1:{state.port}
          </span>
        );
      case "failed":
        return (
          <span className="status" title={state.status.message}>
            <WarningFilled className="text-warning" /> {state.status.message}
          </span>
        );
    }
  })();

  return (
    <SettingsPage title={t("Integrations")} subtitle={t("Use Aktar from other apps on this PC.")}>
      <SettingsSection title="Raycast">
        <Card>
          <CardRow
            icon={<PuzzlePieceRegular fontSize={24} className="accent" />}
            title={t("Aktar for Raycast")}
            subtitle={t(
              "Upload files and the clipboard, search your history, and browse your buckets without opening Aktar. Run “Connect to Aktar” in Raycast to pair it in one click.",
            )}
          >
            <Button icon={<OpenRegular />} onClick={() => api.openUrl(`${websiteURL(language)}raycast/`)}>
              {t("Get Extension")}
            </Button>
          </CardRow>
        </Card>
      </SettingsSection>

      <SettingsSection title={t("Local API")}>
        <Card>
          <ToggleRow
            title={t("Allow local connections")}
            subtitle={t("Listen on 127.0.0.1 so the Raycast extension can reach Aktar. Requests need the token below.")}
            checked={state.enabled}
            onChange={(value) => api.setLocalApiEnabled(value)}
          />
          <CardRow title={t("Status")}>{status}</CardRow>
          <CardRow
            title={t("Port")}
            subtitle={portError ?? t("Change it only if another app already uses this one.")}
          >
            <Input
              className="port-input"
              value={port}
              inputMode="numeric"
              onChange={(_, data) => setPort(data.value.replace(/\D/g, ""))}
              onBlur={applyPort}
              onKeyDown={(event) => event.key === "Enter" && applyPort()}
              aria-label={t("Port")}
            />
          </CardRow>
          <CardRow
            title={t("Token")}
            subtitle={t("Paste it into the extension’s preferences if you don’t use “Connect to Aktar”.")}
          >
            <code className="token">{tokenVisible ? state.token || "-" : "•".repeat(12)}</code>
            <Button
              appearance="subtle"
              icon={tokenVisible ? <EyeOffRegular /> : <EyeRegular />}
              title={tokenVisible ? t("Hide token") : t("Show token")}
              aria-label={tokenVisible ? t("Hide token") : t("Show token")}
              onClick={() => setTokenVisible(!tokenVisible)}
            />
            <Button
              icon={<CopyRegular />}
              disabled={!state.token}
              onClick={() => {
                api.copySecret(state.token);
                flashCopied();
              }}
            >
              {copied ? t("Copied") : t("Copy")}
            </Button>
          </CardRow>
        </Card>
      </SettingsSection>

      {state.enabled && <ApiTokensSection state={state} />}
    </SettingsPage>
  );
}

// MARK: - About

function LinkRow({ title, detail, icon, url }: { title: string; detail?: string; icon: ReactElement; url: string }) {
  return (
    <button type="button" className="card-row link-row" onClick={() => api.openUrl(url)} title={url}>
      <div className="card-row-icon secondary">{icon}</div>
      <div className="card-row-text">
        <Text>{title}</Text>
      </div>
      {detail && (
        <Text size={200} className="secondary">
          {detail}
        </Text>
      )}
      <OpenRegular className="secondary" />
    </button>
  );
}

function AboutSettings() {
  const { t, info, language } = useI18n();
  const [updateStatus] = useUpdateStatus();
  const website = websiteURL(language);
  const checking = updateStatus.kind === "checking" || updateStatus.kind === "downloading";

  return (
    <SettingsPage title={t("About")} subtitle={t("Version details, links, and who makes Aktar.")}>
      <div className="about-header">
        <img src={appIcon} alt="" width={64} height={64} draggable={false} />
        <div className="about-text">
          <Text size={500} weight="semibold">
            Aktar
          </Text>
          <Text className="secondary">{t("Your files. Your storage. One shortcut away.")}</Text>
          {info && (
            <Text size={200} className="secondary selectable">
              {t("Version {0}", info.version)}
            </Text>
          )}
        </div>
        <div className="spacer" />
        {info?.updatesItself && (
          <Button disabled={checking} onClick={() => api.checkForUpdates()}>
            {t("Check for Updates…")}
          </Button>
        )}
      </div>

      <SettingsSection title="Aktar">
        <Card>
          <LinkRow title={t("Website")} detail="getaktar.com" icon={<GlobeRegular />} url={website} />
          <LinkRow title={t("Source Code")} icon={<CodeRegular />} url={links.repository} />
          <LinkRow title={t("What’s New")} icon={<SparkleRegular />} url={links.releases} />
          <LinkRow title={t("Report an Issue")} icon={<BugRegular />} url={links.issues} />
        </Card>
      </SettingsSection>

      <SettingsSection title={t("Developer")}>
        <Card>
          <LinkRow title="Mert Topuz" detail="merttopuz.com" icon={<PersonCircleRegular />} url={links.developerWebsite} />
          <LinkRow title="GitHub" detail="@merttopuz" icon={<PlugConnectedRegular />} url={links.developerGitHub} />
          <LinkRow title={t("Buy Me a Coffee")} icon={<DrinkCoffeeRegular />} url={links.sponsor} />
        </Card>
      </SettingsSection>

      <Text size={200} className="secondary">
        {t("Free and open source under the MIT License.")}
      </Text>
    </SettingsPage>
  );
}
