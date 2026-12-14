import {
  Button,
  Checkbox,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Field,
  Input,
  Link,
  Menu,
  MenuItem,
  MenuList,
  MenuPopover,
  MenuTrigger,
  MessageBar,
  MessageBarActions,
  MessageBarBody,
  MessageBarTitle,
  Radio,
  RadioGroup,
  Select,
  Spinner,
  Switch,
  Tab,
  TabList,
  Text,
  Textarea,
} from "@fluentui/react-components";
import { ChevronDownRegular, DismissRegular } from "@fluentui/react-icons";
import { useEffect, useRef, useState } from "react";
import { findS3Provider, providerEndpoint, providerPublicURL, s3Providers, type S3ProviderPreset } from "../lib/s3Providers";

import {
  api,
  errorMessage,
  kindOfPreset,
  configCapabilities,
  presetCapabilities,
  newHttpUploader,
  activeExpiryDurations,
  copiedLinkLabels,
  copiedLinks,
  type CopiedLink,
  expiryChoices,
  expiryDurations,
  fileKinds,
  folderUploadModes,
  imageFormats,
  imageMetadataPolicies,
  imageQualities,
  imageSizes,
  temporaryLinkDurations,
  edgeLinkDays,
  thumbnailModes,
  watermarkOpacities,
  watermarkPositions,
  type ConnectionResult,
  type DestinationConfig,
  type EncryptionMode,
  type ExpiryRulesCheck,
  type FileKind,
  type FileRouting,
  type FolderUploadMode,
  type FormRules,
  type ImageFormat,
  type ImageMetadataPolicy,
  type ImageProcessing,
  type OutputMode,
  type ProviderPreset,
  type StorageKind,
  type HttpUploader,
  type FtpsMode,
  type ThumbnailMode,
  type WatchHook,
  type Watermark,
  type WatermarkPosition,
  usesTrash,
} from "../lib/api";
import {
  cleanURLTemplate,
  defaultObjectPathTemplate,
  durationLabel,
  durationsLabel,
  expiryRulesExplanation,
  formatDateTime,
  ownDomainHost,
  providerName,
  rulesStatusMessage,
  temporaryLinkLabel,
  edgeLinkLabel,
  usesShortCode,
} from "../lib/format";
import { useDestinations, usePresetInfos, useSettings, useShortLinkProviders } from "../lib/hooks";
import { copiesConfig, copyCandidates, CopiesFormSection } from "./CopiesFormSection";
import { formProblem, formSettings, shortLinkFormState, type ShortLinkFormState } from "../lib/shortLinks";
import { useI18n, type Translate } from "../lib/i18n";
import { defaultThumbnailPrefix, normalizedThumbnailPrefix, thumbnailPrefixProblem } from "../lib/thumbnails";
import { ConnectionTestResult } from "./ConnectionTestResult";
import { BucketCheckDialog } from "./BucketCheckDialog";
import { ProviderGlyph } from "./ProviderPicker";
import { CustomUploaderFormSection } from "./CustomUploaderFormSection";
import { ConfirmDialog } from "./Dialogs";
import { HookEditor } from "./HookEditor";
import { emptyPageLook, hasPageLookProblem, pageLookDraft, PageLookFormSection, pageThemeConfig, type PageLookDraft } from "./PageLookFormSection";
import { ShortcutRecorder } from "./ShortcutRecorder";
import { ShortLinksFormSection } from "./ShortLinksFormSection";
import { EdgeFormSection } from "./EdgeFormSection";
import { isOwnSubmit } from "../lib/forms";
import {
  MoreDestinationsFormSection,
  UploadProviderFormSection,
  defaultGithubTemplate,
  defaultPcloudFolder,
  githubApi,
  githubPublicBaseURL,
  isGithubRepo,
  moreSettingsOf,
  morePresets,
  nextcloudEndpoint,
  normalizedGithubRepo,
  serverAddressProblem,
  type MoreSettings,
} from "./MoreDestinationsFormSection";
import { findUploadProvider, uploadProviders } from "../lib/uploadProviders";
import { isLinux } from "../lib/platform";

/** Offered until `storage_presets` answers, in the same order. */
const fallbackPresets: ProviderPreset[] = [
  "cloudflareR2",
  "amazonS3",
  "minIO",
  "backblazeB2",
  "digitalOceanSpaces",
  "customS3",
  "webdav",
  "nextcloud",
  "sftp",
  "ftp",
  "ftps",
  "scp",
  "github",
  "immich",
  "localFolder",
  "customHTTP",
];

/** The Provider list's value for a service of the upload provider list. */
const providerOption = (id: string) => `provider:${id}`;

/** The path template a new destination of a preset starts with. */
const presetTemplate = (preset: ProviderPreset) =>
  preset === "github" ? defaultGithubTemplate : preset === "immich" || preset === "customHTTP" ? "{filename}.{ext}" : defaultObjectPathTemplate;

const defaultRegion = (preset: ProviderPreset) => (preset === "amazonS3" ? "us-east-1" : kindOfPreset(preset) === "s3" ? "auto" : "");

/** Why a WebDAV server URL can't be used, or null: it needs https, except
 * on this computer (docs/storage-backends.md). */
export function serverURLProblem(raw: string, t: Translate): string | null {
  const trimmed = raw.trim();
  if (trimmed === "") return null;
  try {
    const url = new URL(trimmed.includes("://") ? trimmed : `https://${trimmed}`);
    if (url.protocol === "https:") return null;
    const local = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname.toLowerCase());
    if (url.protocol === "http:" && local) return null;
    if (url.protocol === "http:") return t("The Server URL has to start with https://. Only localhost can use http://.");
  } catch {
    // Reported below.
  }
  return t("Enter the folder’s full address, such as https://cloud.example.com/remote.php/dav/files/me/aktar.");
}

/** Why an SFTP server can't be used, or null: `host`, `host:port` or
 * `[v6address]:port`, without a user name or path (docs/storage-backends.md). */
export function sftpServerProblem(raw: string, t: Translate): string | null {
  const trimmed = raw.trim().replace(/^(sftp|ssh):\/\//i, "");
  if (trimmed === "") return null;
  const invalid = t("Enter the server as a host name, such as files.example.com or files.example.com:2222.");
  if (/[\s@/]/.test(trimmed)) return invalid;
  const bracketed = /^\[([0-9a-fA-F:.]+)\](?::(\d+))?$/.exec(trimmed);
  const port = bracketed ? bracketed[2] : (trimmed.match(/:/g) ?? []).length === 1 ? trimmed.split(":")[1] : undefined;
  if (!bracketed && trimmed.startsWith("[")) return invalid;
  if (port !== undefined && !(/^\d+$/.test(port) && Number(port) > 0 && Number(port) < 65536)) return invalid;
  if (!bracketed && (trimmed.match(/:/g) ?? []).length === 1 && trimmed.split(":")[0] === "") return invalid;
  return null;
}

/** Whether a secret is a private key rather than a password, as Rust tells. */
const isPrivateKey = (secret: string) => /^\s*(-----BEGIN|PuTTY-User-Key-File-)/.test(secret);

/** MinIO deployments commonly run without DNS-based virtual-hosted buckets. */
const defaultForcePathStyle = (preset: ProviderPreset) => preset === "minIO";

const r2Endpoint = (accountID: string) => `https://${accountID}.r2.cloudflarestorage.com`;

/** An extension as "Use for" keeps it: without leading dots, lowercase,
 * 1 to 16 letters and digits. Null when it can't be one. */
function normalizedExtension(raw: string): string | null {
  const extension = raw.trim().replace(/^\.+/, "").toLowerCase();
  return /^[a-z0-9]{1,16}$/.test(extension) ? extension : null;
}

/** "dmg, .zip  tar": the extensions typed, and the ones that can't be one. */
function parseExtensions(text: string): { extensions: string[]; invalid: string[] } {
  const extensions: string[] = [];
  const invalid: string[] = [];
  for (const part of text.split(/[\s,]+/).filter(Boolean)) {
    const extension = normalizedExtension(part);
    if (extension === null) invalid.push(part);
    else if (!extensions.includes(extension)) extensions.push(extension);
  }
  return { extensions, invalid };
}

/** A Cloudflare zone ID: 32 hex digits, as the dashboard shows it. */
const isZoneId = (zone: string) => /^[0-9a-f]{32}$/i.test(zone.trim());

interface Props {
  open: boolean;
  /** The destination being edited, or null to add one. */
  existing: DestinationConfig | null;
  /** Adding one filled in from an uploader file (its consent screen was
   * confirmed); nothing is saved until Save. */
  prefilled?: { config: DestinationConfig; token: string } | null;
  /** A new destination's provider, picked in the provider grid. */
  initialPreset?: ProviderPreset | null;
  onSaved: (destination: DestinationConfig) => void;
  onCancel: () => void;
}

type FormTab = "essentials" | "advanced";

/** The Advanced tab's sidebar, in its order. */
type AdvancedSection =
  | "objectPath"
  | "uploadDefaults"
  | "useFor"
  | "copies"
  | "encryption"
  | "shortcut"
  | "replacing"
  | "beforeUpload"
  | "afterUpload"
  | "watermark"
  | "pageLook"
  | "shortLinks"
  | "edge"
  | "processing";

const advancedOrder: AdvancedSection[] = [
  "objectPath",
  "uploadDefaults",
  "useFor",
  "copies",
  "encryption",
  "shortcut",
  "replacing",
  "beforeUpload",
  "afterUpload",
  "watermark",
  "pageLook",
  "shortLinks",
  "edge",
  "processing",
];

function advancedTitle(section: AdvancedSection, t: Translate): string {
  switch (section) {
    case "objectPath":
      return t("Object Path");
    case "uploadDefaults":
      return t("Upload Defaults");
    case "useFor":
      return t("Use For");
    case "copies":
      return t("Copies and Fallback");
    case "encryption":
      return t("Share Page");
    case "shortcut":
      return t("Keyboard Shortcut");
    case "replacing":
      return t("Replacing Files");
    case "beforeUpload":
      return t("Before Upload");
    case "afterUpload":
      return t("After Upload");
    case "watermark":
      return t("Watermark");
    case "pageLook":
      return t("Page Look");
    case "shortLinks":
      return t("Short Links");
    case "edge":
      return "Aktar Edge";
    case "processing":
      return t("Processing");
  }
}

/** The Advanced tab's section list; a dot marks one changed from its
 * defaults. */
function AdvancedNav({
  sections,
  current,
  onPick,
  changed,
}: {
  sections: AdvancedSection[];
  current: AdvancedSection;
  onPick: (section: AdvancedSection) => void;
  changed: (section: AdvancedSection) => boolean;
}) {
  const { t } = useI18n();
  return (
    <nav className="advanced-nav">
      {sections.map((section) => (
        <button
          key={section}
          type="button"
          className={`advanced-nav-item ${section === current ? "selected" : ""}`}
          aria-current={section === current ? "page" : undefined}
          onClick={() => onPick(section)}
        >
          <span className="ellipsis grow">{advancedTitle(section, t)}</span>
          {changed(section) && <span className="changed-dot" aria-label={t("Changed from default")} />}
        </button>
      ))}
      <Text size={100} className="secondary advanced-nav-legend">
        <span className="changed-dot" /> {t("Changed from default")}
      </Text>
    </nav>
  );
}

export function DestinationForm({ open, existing, prefilled = null, initialPreset: pickedPreset = null, onSaved, onCancel }: Props) {
  const { t, locale } = useI18n();
  const presetInfos = usePresetInfos();
  const [preset, setPreset] = useState<ProviderPreset>("cloudflareR2");
  const presetInfo = presetInfos.find((info) => info.preset === preset);
  /** The kind and capabilities of the preset being picked: the fields and
   * controls follow them, not the saved destination. */
  const kind: StorageKind = presetInfo?.kind ?? kindOfPreset(preset);
  const isS3 = kind === "s3";
  /** SFTP and SCP: the same server, folder, sign-in and host key fields. */
  const isSsh = kind === "sftp" || kind === "scp";
  /** FTP and FTPS: server, folder, user name and password. */
  const isFtp = kind === "ftp";
  /** A custom uploader: its server names files and gives the links. */
  const isHttp = kind === "http";
  /** Nextcloud, GitHub, Immich, pCloud and a local folder have their own
   * fields (MoreDestinationsFormSection). */
  const isMore = morePresets.includes(preset);
  /** Signed in with a token alone. */
  const tokenOnly = kind === "github" || kind === "immich" || kind === "pcloud";
  const presets = presetInfos.length > 0 ? presetInfos.map((info) => info.preset) : fallbackPresets;
  const [tab, setTab] = useState<FormTab>("essentials");
  const [advancedSection, setAdvancedSection] = useState<AdvancedSection>("objectPath");
  const [name, setName] = useState("");
  const [accountID, setAccountID] = useState("");
  const [endpoint, setEndpoint] = useState("");
  const [region, setRegion] = useState("auto");
  const [accessKeyId, setAccessKeyId] = useState("");
  const [secretAccessKey, setSecretAccessKey] = useState("");
  /** SFTP: sign in with a password or a private key (both kept in
   * `secretAccessKey`), and the key's passphrase. */
  const [sftpAuth, setSftpAuth] = useState<"password" | "key">("password");
  const [keyPassphrase, setKeyPassphrase] = useState("");
  const [keyFileError, setKeyFileError] = useState<string | null>(null);
  /** SFTP: the server key saving keeps; Test Connection fills it in. */
  const [sshHostKey, setSshHostKey] = useState<string | null>(null);
  /** Custom uploader: the request and answer, and the token typed here
   * (empty keeps the saved one). */
  const [httpUploader, setHttpUploader] = useState<HttpUploader>(newHttpUploader);
  const [httpToken, setHttpToken] = useState("");
  const [httpProblem, setHttpProblem] = useState<string | null>(null);
  /** A custom uploader from the upload provider list ("imgur"), which only
   * asks for its token; null is a custom uploader of the user's own. */
  const [uploadProvider, setUploadProvider] = useState<string | null>(null);
  const pickedUploadProvider = isHttp ? findUploadProvider(uploadProvider) : undefined;
  /** FTPS: explicit or implicit TLS, and the certificate trusted on first
   * use (Test Connection fills it in). */
  const [ftpsMode, setFtpsMode] = useState<FtpsMode>("explicit");
  const [tlsCertFingerprint, setTlsCertFingerprint] = useState<string | null>(null);
  /** SCP: whether the server runs shell commands (Test Connection finds out). */
  const [scpCommands, setScpCommands] = useState<boolean | null>(null);
  /** Nextcloud, GitHub and Immich settings. */
  const [more, setMore] = useState<MoreSettings>(() => moreSettingsOf(null));
  const changeMore = (patch: Partial<MoreSettings>) => {
    setMore((current) => ({ ...current, ...patch }));
    connectionEdited();
  };
  /** Why the local folder can't be a destination, as the Rust side sees it. */
  const [localProblem, setLocalProblem] = useState<string | null>(null);
  const [bucket, setBucket] = useState("");
  const [publicBaseURL, setPublicBaseURL] = useState("");
  const [objectPathTemplate, setObjectPathTemplate] = useState(defaultObjectPathTemplate);
  const [forcePathStyle, setForcePathStyle] = useState(false);
  /** The S3-compatible service picked under Other S3-Compatible. */
  const [s3Provider, setS3Provider] = useState<string | null>(null);
  /** The public URL the picked service last filled in: while the field still
   * holds it, a new bucket or region fills it in again. */
  const [autoPublicURL, setAutoPublicURL] = useState<string | null>(null);
  /** The note suggesting {short} for a domain of the user's own was closed
   * for this destination. */
  const [cleanURLSuggestionDismissed, setCleanURLSuggestionDismissed] = useState(false);
  const [settings] = useSettings();
  /** Upload Defaults; null follows Settings > Output. */
  const [outputMode, setOutputMode] = useState<OutputMode | null>(null);
  const [temporaryLink, setTemporaryLink] = useState<number | null>(null);
  // Aktar Edge's 30 days or 1 year (docs/aktar-edge.md, E3), saved with its
  // own command after the destination; the 7-day link is the fallback.
  const [longLinkDays, setLongLinkDays] = useState<number | null>(null);
  const [copiedLink, setCopiedLink] = useState<CopiedLink>("best");
  const [beforeUploadScript, setBeforeUploadScript] = useState<string | null>(null);
  /** Share Page and Encryption (docs/share-pages.md). */
  const [sharePage, setSharePage] = useState(false);
  /** Deleted files go to the bucket's trash first (src-tauri/src/trash.rs). */
  const [trash, setTrash] = useState(true);
  const [encryption, setEncryption] = useState<EncryptionMode | null>(null);
  /** Copies and Fallback (docs/mirror-destinations.md): local ids. */
  const [mirrors, setMirrors] = useState<string[]>([]);
  const [fallback, setFallback] = useState<string | null>(null);
  const [allDestinations] = useDestinations();
  /** Page Look: how pages written for it look. */
  const [pageLook, setPageLook] = useState<PageLookDraft>(emptyPageLook);
  const [expiryDays, setExpiryDays] = useState(0);
  const [imageMetadata, setImageMetadata] = useState<ImageMetadataPolicy>("removeLocation");
  const [folderUpload, setFolderUpload] = useState<FolderUploadMode>("zip");
  const [imageFormat, setImageFormat] = useState<ImageFormat>("original");
  const [videoFormat, setVideoFormat] = useState<"original" | "mp4">("original");
  const [audioFormat, setAudioFormat] = useState<"original" | "wav">("original");
  const [imageQuality, setImageQuality] = useState<number | null>(null);
  const [imageMaxLongEdge, setImageMaxLongEdge] = useState<number | null>(null);
  /** docs/watermark.md: off, text, or a logo kept on this PC. */
  const [watermarkKind, setWatermarkKind] = useState<"off" | "text" | "logo">("off");
  const [watermarkText, setWatermarkText] = useState("");
  const [watermarkPosition, setWatermarkPosition] = useState<WatermarkPosition>("bottomRight");
  const [watermarkOpacity, setWatermarkOpacity] = useState(50);
  const [watermarkScale, setWatermarkScale] = useState(20);
  /** The logo shown (base64 PNG): the saved one or one just picked. */
  const [watermarkLogo, setWatermarkLogo] = useState<string | null>(null);
  /** What saving does to the saved logo: null leaves it, "" removes it. */
  const [watermarkLogoChange, setWatermarkLogoChange] = useState<string | null>(null);
  const [watermarkError, setWatermarkError] = useState<string | null>(null);
  const [thumbnailMode, setThumbnailMode] = useState<ThumbnailMode>("local");
  const [thumbnailPrefix, setThumbnailPrefix] = useState(defaultThumbnailPrefix);
  const [useForKinds, setUseForKinds] = useState<FileKind[]>([]);
  const [useForExtensions, setUseForExtensions] = useState("");
  /** This destination's own shortcut; for a new one, set once it's saved. */
  const [shortcut, setShortcut] = useState<string | null>(null);
  const [shortcutError, setShortcutError] = useState<string | null>(null);
  const [shortCache, setShortCache] = useState(false);
  const [cloudflareZoneId, setCloudflareZoneId] = useState("");
  /** Typed here; empty keeps the saved one. */
  const [cloudflareToken, setCloudflareToken] = useState("");
  const [hasSavedToken, setHasSavedToken] = useState(false);
  const [removeToken, setRemoveToken] = useState(false);
  const [tokenCheck, setTokenCheck] = useState<{ kind: "checking" } | { kind: "passed" } | { kind: "failed"; message: string } | null>(null);
  const [hooks, setHooks] = useState<WatchHook[]>([]);
  const [hookError, setHookError] = useState<string | null>(null);
  const [shortLinks, setShortLinks] = useState<ShortLinkFormState>(() => shortLinkFormState(null, t));
  /** The provider of the short link token saved for this destination. */
  const [savedShortLinkProvider, setSavedShortLinkProvider] = useState<string | null>(null);
  const shortLinkProviders = useShortLinkProviders();
  /** Saving stopped to ask what happens to the thumbnails already in this
   * bucket folder, which the destination would stop using. */
  const [oldThumbnailPrefix, setOldThumbnailPrefix] = useState<string | null>(null);
  const [testResult, setTestResult] = useState<ConnectionResult | null>(null);
  /** Why the test couldn't reach the bucket at all. */
  const [testError, setTestError] = useState<string | null>(null);
  const testOutcome = useRef<HTMLDivElement>(null);

  // The result is at the bottom of a long form: bring it into view.
  useEffect(() => {
    if (testResult || testError) testOutcome.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, [testResult, testError]);
  const [isTesting, setIsTesting] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [rulesCheck, setRulesCheck] = useState<ExpiryRulesCheck | null>(null);
  const [isCheckingRules, setIsCheckingRules] = useState(false);
  const [rulesError, setRulesError] = useState<string | null>(null);
  /** The rules result obtained in this form (checked, set up, or turned
   * off), which saving records instead of guessing from what was edited. */
  const [formRules, setFormRules] = useState<FormRules>({ kind: "notChecked" });
  const [isConfirmingTurnOff, setIsConfirmingTurnOff] = useState(false);
  /** tmp/{N}d/ folders that already hold files, while confirming set up. */
  const [prefixesInUse, setPrefixesInUse] = useState<string[] | null>(null);

  useEffect(() => {
    if (!open) return;
    setRulesCheck(null);
    setRulesError(null);
    setFormRules({ kind: "notChecked" });
    setIsConfirmingTurnOff(false);
    setPrefixesInUse(null);
    // A new one may start from an uploader file's settings.
    const initial = existing ?? prefilled?.config ?? null;
    setOffersBucketCheck(false);
    setIsCheckingBucket(false);
    offeredBucketCheck.current = false;
    if (existing) api.expiryRulesStatus(existing.id).then(setRulesCheck).catch(() => {});
    setTab("essentials");
    setAdvancedSection("objectPath");
    const initialPreset = initial?.preset ?? pickedPreset ?? "cloudflareR2";
    setPreset(initialPreset);
    setName(initial?.name ?? "");
    setAccountID(initial?.accountID ?? "");
    setEndpoint(initial?.endpoint ?? "");
    setRegion(initial?.region ?? defaultRegion(initialPreset));
    setAccessKeyId("");
    setSecretAccessKey("");
    setSftpAuth("password");
    setKeyPassphrase("");
    setKeyFileError(null);
    setSshHostKey(initial?.sshHostKey ?? null);
    setHttpUploader(initial?.httpUploader ?? newHttpUploader());
    setUploadProvider(initial?.preset === "customHTTP" ? (initial.uploadProvider ?? null) : null);
    setFtpsMode(initial?.ftpsMode ?? "explicit");
    setTlsCertFingerprint(initial?.tlsCertFingerprint ?? null);
    setScpCommands(initial?.scpCommands ?? null);
    setMore(moreSettingsOf(initial));
    setLocalProblem(null);
    setHttpToken(existing ? "" : (prefilled?.token ?? ""));
    setBucket(initial?.bucket ?? "");
    setPublicBaseURL(initial?.publicBaseURL ?? "");
    setObjectPathTemplate(initial?.objectPathTemplate ?? (pickedPreset ? presetTemplate(pickedPreset) : defaultObjectPathTemplate));
    setForcePathStyle(initial?.forcePathStyle ?? defaultForcePathStyle(initialPreset));
    setS3Provider(initial?.preset === "customS3" ? (initial.s3Provider ?? null) : null);
    setAutoPublicURL(null);
    setCleanURLSuggestionDismissed(existing ? isCleanURLSuggestionDismissed(existing.id) : false);
    setOutputMode(initial?.outputMode ?? null);
    setTemporaryLink(initial?.temporaryLink ?? null);
    setLongLinkDays(existing?.edge?.linkDays === 30 || existing?.edge?.linkDays === 365 ? existing.edge.linkDays : null);
    setCopiedLink(initial?.copiedLink ?? "best");
    setBeforeUploadScript(initial?.beforeUploadScript ?? null);
    setSharePage(initial?.sharePage ?? false);
    setTrash(usesTrash(initial ?? undefined));
    setEncryption(initial?.encryption ?? null);
    // Never from an import or a prefilled form: they're this PC's ids.
    setMirrors(existing?.mirrors ?? []);
    setFallback(existing?.fallback ?? null);
    setPageLook(pageLookDraft(initial?.pageTheme));
    setExpiryDays(initial?.expiryDays ?? settings?.deleteAfterDays ?? 0);
    setImageMetadata(initial?.imageMetadata ?? "removeLocation");
    setFolderUpload(initial?.folderUpload ?? "zip");
    setImageFormat(initial?.imageProcessing?.format ?? "original");
    setVideoFormat(initial?.videoProcessing?.format === "mp4" ? "mp4" : "original");
    setAudioFormat(initial?.audioProcessing?.format === "wav" ? "wav" : "original");
    setImageQuality(initial?.imageProcessing?.quality ?? null);
    setImageMaxLongEdge(initial?.imageProcessing?.maxLongEdge ?? null);
    const watermark = initial?.imageProcessing?.watermark;
    setWatermarkKind(watermark?.logo ? "logo" : watermark?.text?.trim() ? "text" : "off");
    setWatermarkText(watermark?.text ?? "");
    setWatermarkPosition(watermark?.position ?? "bottomRight");
    setWatermarkOpacity(watermark?.opacity ?? 50);
    setWatermarkScale(watermark?.scale ?? 20);
    setWatermarkLogo(null);
    setWatermarkLogoChange(null);
    setWatermarkError(null);
    if (existing) api.watermarkLogo(existing.id).then(setWatermarkLogo).catch(() => {});
    setThumbnailMode(initial?.thumbnails ?? "local");
    setThumbnailPrefix(normalizedThumbnailPrefix(initial?.thumbnailPrefix ?? "") ?? defaultThumbnailPrefix);
    setOldThumbnailPrefix(null);
    setUseForKinds(initial?.useFor?.kinds ?? []);
    setUseForExtensions((initial?.useFor?.extensions ?? []).join(", "));
    setShortcut(existing ? (settings?.destinationShortcuts?.[existing.id] ?? null) : null);
    setShortcutError(null);
    setShortCache(initial?.shortCache ?? false);
    setCloudflareZoneId(initial?.cloudflareZoneId ?? "");
    setCloudflareToken("");
    setRemoveToken(false);
    setTokenCheck(null);
    setHasSavedToken(false);
    if (existing) api.hasCloudflareToken(existing.id).then(setHasSavedToken).catch(() => {});
    setHooks(initial?.hooks ?? []);
    setHookError(null);
    setShortLinks(shortLinkFormState(initial?.shortLinks, t));
    setSavedShortLinkProvider(null);
    if (existing) api.savedShortLinkProvider(existing.id).then(setSavedShortLinkProvider).catch(() => {});
    setTestResult(null);
    setTestError(null);
    setSaveError(null);
    // Settings only supply the starting "Delete after" of a new form.
    if (!initial && pickedPreset === "github") setEndpoint(githubApi);
    if (!initial && pickedPreset === "pcloud") setBucket(defaultPcloudFolder);
  }, [open, existing, prefilled]);

  // The saved destination as it is now: an Edge sheet opened from this
  // form (Move and Keep Links) can make another destination the default
  // and take this one's Public Base URL. The header follows, and the field
  // takes the new address so Save doesn't put the old one back.
  const saved = existing ? (allDestinations.find((destination) => destination.id === existing.id) ?? existing) : null;
  const savedPublicBaseURL = useRef(existing?.publicBaseURL ?? null);
  useEffect(() => {
    savedPublicBaseURL.current = existing?.publicBaseURL ?? null;
  }, [open, existing]);
  useEffect(() => {
    if (!saved || savedPublicBaseURL.current === null || saved.publicBaseURL === savedPublicBaseURL.current) return;
    savedPublicBaseURL.current = saved.publicBaseURL;
    setPublicBaseURL(saved.publicBaseURL);
  }, [saved?.publicBaseURL]);

  // The custom uploader's problem, as the Rust side sees it (the https
  // rule, the templates' syntax).
  useEffect(() => {
    if (!isHttp) {
      setHttpProblem(null);
      return;
    }
    let current = true;
    api
      .customUploaderProblem(endpoint, httpUploader)
      .then((problem) => current && setHttpProblem(endpoint.trim() === "" ? null : problem))
      .catch(() => current && setHttpProblem(null));
    return () => {
      current = false;
    };
  }, [isHttp, endpoint, httpUploader]);

  // A local folder inside (or holding) a watched folder, or one that can't
  // be written, as the Rust side sees it.
  useEffect(() => {
    if (preset !== "localFolder" || endpoint.trim() === "") {
      setLocalProblem(null);
      return;
    }
    let current = true;
    const timer = setTimeout(() => {
      api
        .localFolderProblem(endpoint.trim(), existing?.id ?? null)
        .then((problem) => current && setLocalProblem(problem))
        .catch(() => current && setLocalProblem(null));
    }, 300);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [preset, endpoint, existing]);

  const githubRepo = normalizedGithubRepo(bucket);
  /** The Public Base URL saved: GitHub's comes from its link style, and
   * Nextcloud, pCloud and custom uploaders have none of their own. */
  const effectivePublicBaseURL =
    preset === "github"
      ? githubPublicBaseURL(more.githubLinks, githubRepo, more.githubBranch, publicBaseURL)
      : isHttp || preset === "pcloud" || (preset === "nextcloud" && more.nextcloudLinks !== "publicBaseURL")
        ? ""
        : publicBaseURL.trim();
  /** What the destination as filled in can do: the preset's capabilities
   * with what its settings change (links, SCP's commands). */
  const capabilities = configCapabilities(presetInfo?.capabilities ?? presetCapabilities(preset), {
    preset,
    publicBaseURL: effectivePublicBaseURL,
    nextcloud: { server: more.nextcloudServer, userId: more.nextcloudUserId, folder: more.nextcloudFolder, links: more.nextcloudLinks },
    scpCommands,
  });
  /** Nextcloud's user id: the one Test Connection found, else the login. */
  const nextcloudUserId = more.nextcloudUserId || accessKeyId.trim();
  /** Kinds whose links need a Public Base URL. */
  const needsPublicBase =
    isS3 || (kind === "webdav" && preset !== "nextcloud") || isSsh || isFtp || (preset === "nextcloud" && more.nextcloudLinks === "publicBaseURL") || (preset === "github" && more.githubLinks === "custom");

  /** The public links' host when it's a domain of the user's own and the
   * path has no {short} yet, so a note can suggest it; null otherwise. */
  const cleanURLSuggestionHost =
    cleanURLSuggestionDismissed || usesShortCode(objectPathTemplate) ? null : ownDomainHost(publicBaseURL, endpoint);
  const hasNewCredentials = tokenOnly ? secretAccessKey.trim() !== "" : accessKeyId.trim() !== "" && secretAccessKey !== "";
  /** New credentials, or the saved ones; a local folder has none. */
  const hasCredentials = kind === "local" || existing !== null || hasNewCredentials;
  const endpointProblem =
    preset === "nextcloud"
      ? serverAddressProblem(more.nextcloudServer, t)
      : kind === "immich"
        ? serverAddressProblem(endpoint, t)
        : kind === "webdav"
          ? serverURLProblem(endpoint, t)
          : isSsh || isFtp
            ? sftpServerProblem(endpoint, t)
            : kind === "local"
              ? localProblem
              : null;
  const keyProblem =
    isSsh && sftpAuth === "key" && secretAccessKey.trim() !== "" && !isPrivateKey(secretAccessKey)
      ? t("Paste the private key itself, starting with -----BEGIN, or choose its file.")
      : null;
  /** Only S3 needs a bucket (SFTP's folder may be empty: the login
   * folder), GitHub its repository and branch. */
  const hasBucket = isS3 ? bucket.trim() !== "" : kind === "github" ? isGithubRepo(githubRepo) && more.githubBranch.trim() !== "" : true;
  /** Where it connects: Nextcloud's server, pCloud's API host (from
   * signing in), GitHub's API (filled in), or the endpoint field. */
  const hasEndpoint = preset === "nextcloud" ? more.nextcloudServer.trim() !== "" : kind === "github" ? true : endpoint.trim() !== "";
  const canTest = isHttp
    ? endpoint.trim() !== "" && httpProblem === null
    : hasEndpoint && endpointProblem === null && keyProblem === null && hasBucket && hasCredentials;
  const prefixProblem = thumbnailMode === "bucket" ? thumbnailPrefixProblem(thumbnailPrefix, t) : null;
  const invalidExtensions = parseExtensions(useForExtensions).invalid;
  const extensionsProblem =
    invalidExtensions.length > 0
      ? t("Not an extension: {0}. Use letters and digits only, such as dmg or mp4.", invalidExtensions.map((part) => `“${part}”`).join(", "))
      : null;
  const zoneProblem = cloudflareZoneId.trim() !== "" && !isZoneId(cloudflareZoneId) ? t("The Cloudflare zone ID isn’t valid.") : null;
  const shortLinksProblem =
    shortLinks.providerId !== null &&
    (shortLinkProviders === null ||
      formProblem(shortLinks, shortLinkProviders, savedShortLinkProvider !== null && savedShortLinkProvider === shortLinks.providerId, t) !== null);
  /** A provider's token (Imgur's Client ID) is required for a new one. */
  const providerTokenMissing = pickedUploadProvider !== undefined && pickedUploadProvider.token.required && existing === null && httpToken.trim() === "";
  /** Pages are written here: share pages, encrypted links or requests. */
  const writesPages = capabilities.sharePages || capabilities.fileRequests;

  const advancedSections = advancedOrder.filter((section) => {
    switch (section) {
      case "encryption":
        return capabilities.sharePages;
      case "pageLook":
        return writesPages;
      case "replacing":
        return capabilities.keys;
      case "shortLinks":
        return capabilities.keys;
      case "edge":
        // Every S3-compatible destination: Set Up where it can be (R2, or
        // another service on a domain of its own), else why not.
        return isS3 || Boolean(existing?.edge);
      default:
        return true;
    }
  });
  const isSectionChanged = (section: AdvancedSection): boolean => {
    switch (section) {
      case "objectPath":
        return ![defaultObjectPathTemplate, presetTemplate(preset)].includes(objectPathTemplate.trim());
      case "uploadDefaults":
        return (
          expiryDays !== (settings?.deleteAfterDays ?? 0) ||
          temporaryLink !== null ||
          copiedLink !== "best" ||
          outputMode !== null ||
          imageMetadata !== "removeLocation" ||
          folderUpload !== "zip" ||
          trash !== usesTrash(undefined)
        );
      case "useFor":
        return useForKinds.length > 0 || useForExtensions.trim() !== "";
      case "copies":
        return mirrors.length > 0 || fallback !== null;
      case "encryption":
        return sharePage || encryption !== null;
      case "shortcut":
        return shortcut !== null;
      case "replacing":
        return cloudflareZoneId.trim() !== "" || shortCache;
      case "beforeUpload":
        return beforeUploadScript !== null;
      case "afterUpload":
        return hooks.length > 0;
      case "watermark":
        return watermarkKind !== "off";
      case "pageLook":
        return JSON.stringify(pageLook) !== JSON.stringify(emptyPageLook);
      case "shortLinks":
        return shortLinks.providerId !== null;
      case "edge":
        return Boolean(existing?.edge);
      case "processing":
        return (
          imageFormat !== "original" ||
          imageQuality !== null ||
          imageMaxLongEdge !== null ||
          videoFormat !== "original" ||
          audioFormat !== "original" ||
          thumbnailMode !== "local"
        );
    }
  };
  const currentSection = advancedSections.includes(advancedSection) ? advancedSection : advancedSections[0];
  const showsPane = (pane: AdvancedSection | "essentials") =>
    tab === "essentials" ? pane === "essentials" : pane === currentSection;
  const canSave =
    name.trim() !== "" &&
    extensionsProblem === null &&
    !(writesPages && hasPageLookProblem(pageLook, t)) &&
    zoneProblem === null &&
    !shortLinksProblem &&
    hasBucket &&
    (isHttp ? endpoint.trim() !== "" : hasEndpoint) &&
    endpointProblem === null &&
    keyProblem === null &&
    prefixProblem === null &&
    (isHttp ? httpProblem === null && !providerTokenMissing : (!needsPublicBase || effectivePublicBaseURL !== "") && hasCredentials);

  const currentConfig = (): DestinationConfig => ({
    id: existing?.id ?? "",
    name: name.trim(),
    preset,
    accountID: preset === "cloudflareR2" ? accountID.trim() : null,
    endpoint:
      preset === "nextcloud"
        ? nextcloudEndpoint(more.nextcloudServer, nextcloudUserId, more.nextcloudFolder) || more.nextcloudServer.trim()
        : kind === "github"
          ? endpoint.trim() || githubApi
          : endpoint.trim(),
    // WebDAV keeps these fields, empty; SFTP, SCP, FTP and pCloud keep
    // their folder in `bucket`, GitHub its owner/repo.
    region: isS3 ? region.trim() : "",
    bucket: isS3 || isSsh || isFtp || kind === "pcloud" ? bucket.trim() : kind === "github" ? githubRepo : "",
    publicBaseURL: effectivePublicBaseURL,
    objectPathTemplate: objectPathTemplate.trim() || defaultObjectPathTemplate,
    forcePathStyle: isS3 && forcePathStyle,
    s3Provider: preset === "customS3" ? (pickedProvider?.id ?? null) : null,
    isDefault: saved?.isDefault ?? false,
    outputMode,
    expiryDays,
    temporaryLink,
    copiedLink: copiedLink === "best" ? null : copiedLink,
    beforeUploadScript,
    imageMetadata,
    folderUpload,
    imageProcessing: imageProcessingConfig(),
    videoProcessing: videoFormat === "original" ? null : { format: videoFormat },
    audioProcessing: audioFormat === "original" ? null : { format: audioFormat },
    thumbnails: thumbnailMode,
    thumbnailPrefix: thumbnailPrefixConfig(),
    useFor: useForConfig(),
    shortCache: shortCache || null,
    cloudflareZoneId: isZoneId(cloudflareZoneId) ? cloudflareZoneId.trim().toLowerCase() : null,
    hooks: hooks.length > 0 ? hooks : null,
    shortLinks: formSettings(shortLinks, shortLinkProviders, t),
    sharePage: (sharePage && capabilities.sharePages) || null,
    encryption: capabilities.sharePages ? encryption : null,
    pageTheme: writesPages ? pageThemeConfig(pageLook) : null,
    // Set up again by the next request when the origin changes.
    requestCorsOrigin: existing?.requestCorsOrigin ?? null,
    sshHostKey: isSsh ? sshHostKey : null,
    trash: trash ? null : false,
    ...copiesConfig(mirrors, fallback, copyCandidates(allDestinations ?? [], existing?.id ?? null, Boolean(capabilities.sharePages && encryption))),
    httpUploader: isHttp ? httpUploader : null,
    uploadProvider: isHttp ? uploadProvider : null,
    ftpsMode: preset === "ftps" ? ftpsMode : null,
    tlsCertFingerprint: preset === "ftps" ? tlsCertFingerprint : null,
    scpCommands: kind === "scp" ? scpCommands : null,
    nextcloud:
      preset === "nextcloud"
        ? { server: more.nextcloudServer.trim().replace(/\/+$/, ""), userId: nextcloudUserId, folder: more.nextcloudFolder.trim(), links: more.nextcloudLinks }
        : null,
    githubBranch: kind === "github" ? more.githubBranch.trim() || null : null,
    immichLinks: kind === "immich" && more.immichLinks !== "page" ? more.immichLinks : null,
    // Rust keeps the saved one; Edge has its own commands.
    edge: existing?.edge ?? null,
  });

  /** Null when it claims nothing, so uploads only come here when picked. */
  const useForConfig = (): FileRouting | null => {
    const extensions = parseExtensions(useForExtensions).extensions;
    const kinds = fileKinds.filter((kind) => useForKinds.includes(kind));
    return kinds.length === 0 && extensions.length === 0 ? null : { kinds, extensions };
  };

  /** Sets the destination's shortcut right away; a failure says why and
   * keeps the old one. */
  const changeShortcut = async (accelerator: string | null) => {
    if (!existing) {
      // Set once the destination is saved and has its ID.
      setShortcut(accelerator);
      setShortcutError(null);
      api.setShortcutPaused(false).catch(() => {});
      return;
    }
    try {
      await api.setDestinationShortcut(existing.id, accelerator);
      setShortcut(accelerator);
      setShortcutError(null);
    } catch (error) {
      setShortcutError(errorMessage(error));
      api.setShortcutPaused(false).catch(() => {});
    }
  };

  const checkToken = async () => {
    setTokenCheck({ kind: "checking" });
    try {
      await api.checkCloudflareToken(existing?.id ?? null, cloudflareToken.trim() || null);
      setTokenCheck({ kind: "passed" });
    } catch (error) {
      setTokenCheck({ kind: "failed", message: errorMessage(error) });
    }
  };

  /** What saving does with the Cloudflare token: null keeps it. */
  const tokenChange = (): string | null => (cloudflareToken.trim() ? cloudflareToken.trim() : removeToken ? "" : null);

  /** Kept while thumbnails aren't in the bucket, so switching back finds
   * the same folder; null for the default one. */
  const thumbnailPrefixConfig = (): string | null => {
    const prefix = normalizedThumbnailPrefix(thumbnailPrefix);
    if (!prefix || thumbnailPrefixProblem(thumbnailPrefix, t) !== null) return existing?.thumbnailPrefix ?? null;
    return prefix === defaultThumbnailPrefix ? null : prefix;
  };

  /** None when it's all off, so photos go up untouched. */
  const imageProcessingConfig = (): ImageProcessing | null => {
    const watermark = watermarkConfig();
    if (imageFormat === "original" && imageQuality === null && imageMaxLongEdge === null && !watermark) return null;
    return {
      format: imageFormat,
      quality: imageQuality,
      maxLongEdge: imageMaxLongEdge,
      ...(watermark ? { watermark } : {}),
    };
  };

  /** None when off, without text, or a logo that isn't there. */
  const watermarkConfig = (): Watermark | null => {
    const common = { position: watermarkPosition, opacity: watermarkOpacity, scale: watermarkScale };
    switch (watermarkKind) {
      case "off":
        return null;
      case "text": {
        const text = watermarkText.trim();
        return text ? { text, ...common } : null;
      }
      case "logo":
        return watermarkLogo ? { logo: true, ...common } : null;
    }
  };

  const chooseWatermarkLogo = async () => {
    try {
      const picked = await api.pickWatermarkLogo();
      if (!picked) return;
      setWatermarkLogo(picked);
      setWatermarkLogoChange(picked);
      setWatermarkError(null);
    } catch (error) {
      setWatermarkError(errorMessage(error));
    }
  };

  const credentials = () =>
    isHttp
      ? httpToken !== "" || existing === null
        ? { accessKeyId: "", secretAccessKey: httpToken.trim(), sessionToken: null, keyPassphrase: null }
        : null
      : kind === "local"
        ? null
        : hasNewCredentials
          ? {
              // GitHub, Immich and pCloud have a token alone.
              accessKeyId: tokenOnly ? "" : accessKeyId,
              secretAccessKey: tokenOnly ? secretAccessKey.trim() : secretAccessKey,
              sessionToken: null,
              keyPassphrase: isSsh && sftpAuth === "key" && keyPassphrase !== "" ? keyPassphrase : null,
            }
          : null;

  /** "Choose Key File…": its text goes in the field; the file isn't kept. */
  const chooseKeyFile = async () => {
    setKeyFileError(null);
    try {
      const text = await api.readPrivateKeyFile();
      if (text !== null) {
        setSecretAccessKey(text);
        setTestResult(null);
        setTestError(null);
      }
    } catch (error) {
      setKeyFileError(errorMessage(error));
    }
  };

  /** The bucket a rules result is about, so saving can tell whether the
   * connection was edited after it. */
  const currentConnection = () => {
    const config = currentConfig();
    return { endpoint: config.endpoint, bucket: config.bucket, region: config.region };
  };

  const pickedProvider = preset === "customS3" ? findS3Provider(s3Provider) : undefined;

  /** Only while the field is empty or still holds what was filled in. */
  const fillPublicURL = (provider: S3ProviderPreset, nextBucket: string, nextRegion: string) => {
    if (publicBaseURL && publicBaseURL !== autoPublicURL) return;
    const url = providerPublicURL(provider, nextBucket, nextRegion);
    if (!url) return;
    setPublicBaseURL(url);
    setAutoPublicURL(url);
  };

  /** Fills in what the service decides; Other leaves the fields as they are. */
  const pickProvider = (id: string | null) => {
    setS3Provider(id);
    const provider = findS3Provider(id);
    if (!provider) return;
    setRegion(provider.defaultRegion);
    setEndpoint(providerEndpoint(provider, provider.defaultRegion));
    setForcePathStyle(provider.pathStyle);
    fillPublicURL(provider, bucket, provider.defaultRegion);
    connectionEdited();
  };

  const pickRegion = (next: string, provider: S3ProviderPreset) => {
    setRegion(next);
    setEndpoint(providerEndpoint(provider, next));
    fillPublicURL(provider, bucket, next);
    connectionEdited();
  };

  /** A rules result for the bucket the form pointed at before isn't true of
   * the one it points at now. */
  const connectionEdited = () => {
    setTestResult(null);
    setTestError(null);
    setRulesError(null);
    if (formRules.kind === "checked" || rulesCheck) {
      setFormRules({ kind: "notChecked" });
      setRulesCheck(null);
    }
  };

  /** Check Bucket: open, and whether it's offered after the first good
   * test of a new S3 destination (once per form). */
  const [isCheckingBucket, setIsCheckingBucket] = useState(false);
  const [offersBucketCheck, setOffersBucketCheck] = useState(false);
  const offeredBucketCheck = useRef(false);

  const setUpRules = async () => {
    setIsCheckingRules(true);
    setRulesError(null);
    try {
      // Files already in those folders would start expiring with the
      // rules, so that's confirmed first.
      const inUse = await api.expiryPrefixesInUse(currentConfig(), credentials());
      if (inUse.length > 0) {
        setPrefixesInUse(inUse);
        setIsCheckingRules(false);
        return;
      }
    } catch {
      // Setting up reports the same problem, with more to go on.
    }
    await applyRules();
  };

  /** A preset, or a service of the upload provider list (a custom
   * uploader with its request filled in). Fields only a new destination
   * has yet get the kind's defaults. */
  const pickPreset = (value: string) => {
    const service = value.startsWith("provider:") ? findUploadProvider(value.slice("provider:".length)) : undefined;
    const next: ProviderPreset = service ? "customHTTP" : (value as ProviderPreset);
    const templateUntouched = [defaultObjectPathTemplate, defaultGithubTemplate, "{filename}.{ext}", ""].includes(objectPathTemplate.trim());
    setPreset(next);
    setRegion(defaultRegion(next));
    setForcePathStyle(defaultForcePathStyle(next));
    setUploadProvider(service?.id ?? null);
    if (service) {
      setEndpoint(service.endpoint);
      setHttpUploader(service.httpUploader);
    }
    if (!existing && templateUntouched) setObjectPathTemplate(presetTemplate(next));
    if (next === "github" && endpoint.trim() === "") setEndpoint(githubApi);
    if (next !== "github" && endpoint.trim() === githubApi) setEndpoint("");
    if (next === "pcloud" && bucket.trim() === "") setBucket(defaultPcloudFolder);
    if (next !== "pcloud" && bucket.trim() === defaultPcloudFolder) setBucket("");
    connectionEdited();
  };

  const test = async () => {
    setIsTesting(true);
    setTestResult(null);
    setTestError(null);
    try {
      const result = await api.testConnection(currentConfig(), credentials());
      // The key the server showed is the one saving keeps, a changed one
      // too: testing again then signs in with it. The same for an FTPS
      // server's certificate.
      if (result.hostKey) setSshHostKey(result.hostKey);
      if (result.tlsCertFingerprint) setTlsCertFingerprint(result.tlsCertFingerprint);
      if (result.scpCommands !== undefined) setScpCommands(result.scpCommands);
      // What the server says about itself fills in what's still empty.
      if (result.nextcloudUserId) setMore((current) => ({ ...current, nextcloudUserId: result.nextcloudUserId ?? "" }));
      if (result.defaultBranch) setMore((current) => (current.githubBranch.trim() ? current : { ...current, githubBranch: result.defaultBranch ?? "" }));
      if (result.externalDomain && kind === "immich" && publicBaseURL.trim() === "") setPublicBaseURL(result.externalDomain);
      setTestResult(result);
      // Offered once, after a new S3 destination's first good test.
      if (!existing && isS3 && result.bucketReachable && !offeredBucketCheck.current) {
        offeredBucketCheck.current = true;
        setOffersBucketCheck(true);
      }
    } catch (error) {
      setTestError(errorMessage(error));
    } finally {
      setIsTesting(false);
    }
  };

  const applyRules = async () => {
    setPrefixesInUse(null);
    setIsCheckingRules(true);
    setRulesError(null);
    try {
      const connection = currentConnection();
      const check = await api.setUpExpiryRules(currentConfig(), credentials());
      setRulesCheck(check);
      setFormRules({ kind: "checked", check, connection });
    } catch (error) {
      setRulesError(errorMessage(error));
    } finally {
      setIsCheckingRules(false);
    }
  };

  /** "Turn Off" marks the destination not active; "Turn Off and Remove
   * Rules" also takes Aktar's rules out of the bucket first. */
  const turnOffRules = async (removingRules: boolean) => {
    setIsConfirmingTurnOff(false);
    setIsCheckingRules(true);
    setRulesError(null);
    try {
      const connection = currentConnection();
      if (removingRules) await api.removeExpiryRules(currentConfig(), credentials());
      setRulesCheck(null);
      setFormRules({ kind: "checked", check: null, connection });
    } catch (error) {
      setRulesError(errorMessage(error));
    } finally {
      setIsCheckingRules(false);
    }
  };

  /** `deleteOldThumbnails`: the answer about the bucket folder of
   * thumbnails saving would stop using; asked first when there's one. */
  const save = async (deleteOldThumbnails?: boolean) => {
    setOldThumbnailPrefix(null);
    setIsSaving(true);
    setSaveError(null);
    try {
      const config = currentConfig();
      if (deleteOldThumbnails === undefined && existing) {
        const old = await api.thumbnailCleanupPrefix(config).catch(() => null);
        if (old) {
          setOldThumbnailPrefix(old);
          return;
        }
      }
      const saved = await api.saveDestination(
        config,
        credentials(),
        formRules,
        deleteOldThumbnails ?? false,
        tokenChange(),
        shortLinks.token.trim() || null,
        watermarkLogoChange,
      );
      if (!existing && shortcut) await api.setDestinationShortcut(saved.id, shortcut).catch(() => {});
      if (existing?.edge && (existing.edge.linkDays ?? null) !== longLinkDays) await api.setDestinationEdgeLink(saved.id, longLinkDays).catch(() => {});
      // A new destination's note closed before it had an id.
      if (cleanURLSuggestionDismissed) dismissCleanURLSuggestion(saved.id);
      onSaved(saved);
    } catch (error) {
      setSaveError(errorMessage(error));
    } finally {
      setIsSaving(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && onCancel()}>
      <DialogSurface className="destination-form">
        <form
          onSubmit={(event) => {
            event.preventDefault();
            // Sheets opened from this form (Edge, Add Webhook) have forms of
            // their own; their submits never save the destination.
            if (canSave && isOwnSubmit(event)) void save();
          }}
        >
          <DialogBody>
            <DialogTitle className="visually-hidden">{existing ? t("Edit Destination") : t("Add Destination")}</DialogTitle>
            <div className="form-header">
              <div className="form-header-title">
                <span className="form-provider-tile">
                  <ProviderGlyph preset={preset} />
                </span>
                <div>
                  <Text weight="semibold">{name.trim() || (existing ? t("Edit Destination") : t("Add Destination"))}</Text>
                  <Text size={200} className="secondary">
                    {saved?.isDefault ? `${providerName(preset, t)} · ${t("default destination")}` : providerName(preset, t)}
                  </Text>
                </div>
              </div>
              <TabList size="small" selectedValue={tab} onTabSelect={(_, data) => setTab(data.value as FormTab)}>
                <Tab value="essentials">{t("Essentials")}</Tab>
                <Tab value="advanced">{t("Advanced")}</Tab>
              </TabList>
            </div>
            <DialogContent className="form-content">
<div className="form-layout">
              {tab === "advanced" && (
                <AdvancedNav sections={advancedSections} current={currentSection} onPick={setAdvancedSection} changed={isSectionChanged} />
              )}
              <div className="form-panes">
              <div className="form-pane" hidden={!showsPane("essentials")}>
              <div className="form-group">
                <Field label={t("Provider")}>
                  <Select
                    value={pickedUploadProvider ? providerOption(pickedUploadProvider.id) : preset}
                    onChange={(_, data) => pickPreset(data.value)}
                  >
                    {presets.map((value) => (
                      <option key={value} value={value}>
                        {providerName(value, t)}
                      </option>
                    ))}
                    {uploadProviders.length > 0 && (
                      <optgroup label={t("From a service")}>
                        {uploadProviders.map((provider) => (
                          <option key={provider.id} value={providerOption(provider.id)}>
                            {provider.name}
                          </option>
                        ))}
                      </optgroup>
                    )}
                  </Select>
                </Field>
                <Field label={t("Profile Name")} required>
                  <Input value={name} placeholder={t("Production Files")} onChange={(_, data) => setName(data.value)} />
                </Field>
              </div>

              {pickedUploadProvider ? (
                <UploadProviderFormSection
                  provider={pickedUploadProvider}
                  token={httpToken}
                  onTokenChange={(next) => {
                    setHttpToken(next);
                    connectionEdited();
                  }}
                  hasSavedToken={existing?.preset === "customHTTP"}
                  onEditAsCustom={() => setUploadProvider(null)}
                />
              ) : isMore ? (
                <MoreDestinationsFormSection
                  preset={preset}
                  existing={existing?.preset === preset ? existing : null}
                  endpoint={endpoint}
                  onEndpointChange={(next) => {
                    setEndpoint(next);
                    connectionEdited();
                  }}
                  bucket={bucket}
                  onBucketChange={(next) => {
                    setBucket(next);
                    connectionEdited();
                  }}
                  publicBaseURL={publicBaseURL}
                  onPublicBaseURLChange={(next) => {
                    setPublicBaseURL(next);
                    setTestResult(null);
                    setTestError(null);
                  }}
                  login={accessKeyId}
                  onLoginChange={(next) => {
                    setAccessKeyId(next);
                    connectionEdited();
                  }}
                  secret={secretAccessKey}
                  onSecretChange={(next) => {
                    setSecretAccessKey(next);
                    connectionEdited();
                  }}
                  more={more}
                  onMoreChange={changeMore}
                  problem={endpointProblem}
                />
              ) : isHttp ? (
                <CustomUploaderFormSection
                  uploader={httpUploader}
                  onChange={(next) => {
                    setHttpUploader(next);
                    connectionEdited();
                  }}
                  endpoint={endpoint}
                  onEndpointChange={(next) => {
                    setEndpoint(next);
                    connectionEdited();
                  }}
                  token={httpToken}
                  onTokenChange={(next) => {
                    setHttpToken(next);
                    connectionEdited();
                  }}
                  hasSavedToken={existing?.preset === "customHTTP"}
                  problem={httpProblem}
                  onImported={(filled) => {
                    if (filled.config.httpUploader) setHttpUploader(filled.config.httpUploader);
                    setEndpoint(filled.config.endpoint);
                    if (filled.token) setHttpToken(filled.token);
                    if (!name.trim()) setName(filled.config.name);
                    connectionEdited();
                  }}
                />
              ) : (
              <>
              <Text weight="semibold" className="form-heading">
                {t("Connection")}
              </Text>
              {isS3 ? (
                <div className="form-group">
                  {preset === "cloudflareR2" ? (
                    <Field
                      label={t("Account ID")}
                      hint={endpoint ? endpoint : t("Endpoint is derived from the Account ID.")}
                    >
                      <Input
                        value={accountID}
                        onChange={(_, data) => {
                          setAccountID(data.value);
                          setEndpoint(data.value.trim() ? r2Endpoint(data.value.trim()) : "");
                          connectionEdited();
                        }}
                      />
                    </Field>
                  ) : (
                    <>
                    {preset === "customS3" && s3Providers.length > 0 && (
                      <Field label={t("Service")}>
                        <Select value={s3Provider ?? ""} onChange={(_, data) => pickProvider(data.value || null)}>
                          <option value="">{t("Other")}</option>
                          {s3Providers.map((provider) => (
                            <option key={provider.id} value={provider.id}>
                              {provider.name}
                            </option>
                          ))}
                        </Select>
                      </Field>
                    )}
                    <Field label={t("Endpoint")} required>
                      <Input value={endpoint} placeholder="s3.example.com" 
                        onChange={(_, data) => {
                          setEndpoint(data.value);
                          connectionEdited();
                        }}
                      />
                    </Field>
                    </>
                  )}
                  <Field label={t("Region")}>
                    {pickedProvider && pickedProvider.regions.length > 0 ? (
                      <Select value={region} onChange={(_, data) => pickRegion(data.value, pickedProvider)}>
                        {pickedProvider.regions.map((name) => (
                          <option key={name} value={name}>
                            {name}
                          </option>
                        ))}
                        {!pickedProvider.regions.includes(region) && <option value={region}>{region}</option>}
                      </Select>
                    ) : (
                      <Input
                        value={region}
                        onChange={(_, data) => {
                          setRegion(data.value);
                          connectionEdited();
                        }}
                      />
                    )}
                  </Field>
                  {pickedProvider && (
                    <Text size={200} className="secondary">
                      {[
                        pickedProvider.publicBuckets === "no"
                          ? t("{0} has no public buckets: set Link to a temporary link, or put a CDN in front and use its address as the Public Base URL.", pickedProvider.name)
                          : pickedProvider.publicBuckets === "limited"
                            ? t("{0} lets only some accounts make buckets public; a temporary link works for every account.", pickedProvider.name)
                            : null,
                        pickedProvider.lifecycle ? null : t("{0} doesn’t take lifecycle rules, so Delete after isn’t available here.", pickedProvider.name),
                      ]
                        .filter(Boolean)
                        .join(" ")}{" "}
                      <Link href={pickedProvider.docs} target="_blank">
                        {t("{0} documentation", pickedProvider.name)}
                      </Link>
                    </Text>
                  )}
                  {preset !== "cloudflareR2" && (
                    <Field
                      hint={t("Turn on for servers without a subdomain for each bucket, such as MinIO or a server reached by IP address.")}
                    >
                      <Switch
                        label={t("Use path-style addressing")}
                        checked={forcePathStyle}
                        onChange={(_, data) => {
                          setForcePathStyle(data.checked);
                          setTestResult(null);
                          setTestError(null);
                        }}
                      />
                    </Field>
                  )}
                </div>
              ) : isSsh || isFtp ? (
                <div className="form-group">
                  <Field
                    label={t("Server")}
                    required
                    validationMessage={endpointProblem ?? undefined}
                    hint={
                      isFtp
                        ? preset === "ftps" && ftpsMode === "implicit"
                          ? t("The host name, with :port when it isn’t 990.")
                          : t("The host name, with :port when it isn’t 21.")
                        : t("The host name, with :port when it isn’t 22.")
                    }
                  >
                    <Input
                      value={endpoint}
                      placeholder="files.example.com"
                      spellCheck={false}
                      onChange={(_, data) => {
                        setEndpoint(data.value);
                        // Another server has another key and certificate.
                        setSshHostKey(null);
                        setTlsCertFingerprint(null);
                        setScpCommands(null);
                        connectionEdited();
                      }}
                    />
                  </Field>
                  <Field
                    label={t("Folder")}
                    hint={t("The folder uploads go into, such as /var/www/files, or one in the login folder, such as files. Empty is the login folder.")}
                  >
                    <Input
                      value={bucket}
                      placeholder="/var/www/files"
                      spellCheck={false}
                      onChange={(_, data) => {
                        setBucket(data.value);
                        connectionEdited();
                      }}
                    />
                  </Field>
                  {preset === "ftps" && (
                    <Field label={t("Encryption")}>
                      <RadioGroup
                        layout="horizontal"
                        value={ftpsMode}
                        onChange={(_, data) => {
                          setFtpsMode(data.value as FtpsMode);
                          connectionEdited();
                        }}
                      >
                        <Radio value="explicit" label={t("Explicit")} />
                        <Radio value="implicit" label={t("Implicit")} />
                      </RadioGroup>
                    </Field>
                  )}
                  {preset === "ftps" && tlsCertFingerprint && (
                    <Field label={t("Server Certificate")}>
                      <Text size={200} className="mono selectable break">
                        {tlsCertFingerprint}
                      </Text>
                    </Field>
                  )}
                  {kind === "scp" && scpCommands === false && (
                    <Text size={200} className="secondary">
                      {t("This server doesn’t run commands, so Aktar can’t delete uploads here.")}
                    </Text>
                  )}
                  {isSsh && sshHostKey && (
                    <Field label={t("Server Key")}>
                      <Text size={200} className="mono selectable break">
                        {sshHostKey === existing?.sshHostKey && existing.sshHostKeyFingerprint
                          ? existing.sshHostKeyFingerprint
                          : (testResult?.hostKeyFingerprint ?? sshHostKey)}
                      </Text>
                    </Field>
                  )}
                </div>
              ) : (
                <div className="form-group">
                  <Field
                    label={t("Server URL")}
                    required
                    validationMessage={endpointProblem ?? undefined}
                    hint={t("The address of the folder uploads go into, with its path. For Nextcloud and ownCloud: https://your-server/remote.php/dav/files/your-user-name/folder")}
                  >
                    <Input
                      value={endpoint}
                      placeholder="https://cloud.example.com/remote.php/dav/files/me/aktar"
                      spellCheck={false}
                      onChange={(_, data) => {
                        setEndpoint(data.value);
                        connectionEdited();
                      }}
                    />
                  </Field>
                </div>
              )}

              <Text weight="semibold" className="form-heading">
                {isSsh ? t("Sign In") : t("Credentials")}
              </Text>
              <div className="form-group">
                <Field label={isS3 ? t("Access Key ID") : t("User Name")} required={!existing}>
                  <Input
                    value={accessKeyId}
                    placeholder={existing ? t("Unchanged") : undefined}
                    autoComplete="off"
                    spellCheck={false}
                    onChange={(_, data) => setAccessKeyId(data.value)}
                  />
                </Field>
                {isSsh && (
                  <Field label={t("Sign In With")}>
                    <RadioGroup
                      layout="horizontal"
                      value={sftpAuth}
                      onChange={(_, data) => {
                        setSftpAuth(data.value as "password" | "key");
                        setSecretAccessKey("");
                        setKeyPassphrase("");
                        setKeyFileError(null);
                        setTestResult(null);
                        setTestError(null);
                      }}
                    >
                      <Radio value="password" label={t("Password")} />
                      <Radio value="key" label={t("Private Key")} />
                    </RadioGroup>
                  </Field>
                )}
                {isSsh && sftpAuth === "key" ? (
                  <>
                    <Field
                      label={t("Private Key")}
                      required={!existing}
                      validationMessage={keyProblem ?? keyFileError ?? undefined}
                      hint={t("In OpenSSH format: ed25519, RSA or ECDSA. Only its text is kept, in the system’s password store.")}
                    >
                      <Textarea
                        value={secretAccessKey}
                        placeholder={existing ? t("Unchanged") : "-----BEGIN OPENSSH PRIVATE KEY-----"}
                        spellCheck={false}
                        resize="vertical"
                        className="mono"
                        onChange={(_, data) => {
                          setSecretAccessKey(data.value);
                          setTestResult(null);
                          setTestError(null);
                        }}
                      />
                    </Field>
                    <div>
                      <Button size="small" onClick={() => void chooseKeyFile()}>
                        {t("Choose Key File…")}
                      </Button>
                    </div>
                    <Field label={t("Key Passphrase")} hint={t("Only for an encrypted key.")}>
                      <Input
                        type="password"
                        value={keyPassphrase}
                        autoComplete="off"
                        onChange={(_, data) => {
                          setKeyPassphrase(data.value);
                          setTestResult(null);
                          setTestError(null);
                        }}
                      />
                    </Field>
                  </>
                ) : (
                  <Field label={isS3 ? t("Secret Access Key") : t("Password")} required={!existing}>
                    <Input
                      type="password"
                      value={secretAccessKey}
                      placeholder={existing ? t("Unchanged") : undefined}
                      autoComplete="off"
                      onChange={(_, data) => setSecretAccessKey(data.value)}
                    />
                  </Field>
                )}
                {preset === "ftp" && (
                  <Text size={200} className="secondary">
                    {t("FTP sends your password and files unencrypted. Use FTPS or SFTP if the server offers them.")}
                  </Text>
                )}
              </div>

              <Text weight="semibold" className="form-heading">
                {isS3 ? t("Bucket") : t("Public Link")}
              </Text>
              <div className="form-group">
                {isS3 && (
                  <Field label={t("Bucket")} required>
                    <Input value={bucket} placeholder="screenshots" 
                      spellCheck={false}
                      onChange={(_, data) => {
                        setBucket(data.value);
                        if (pickedProvider) fillPublicURL(pickedProvider, data.value, region);
                        connectionEdited();
                      }}
                    />
                  </Field>
                )}
                <Field
                  label={t("Public Base URL")}
                  required
                  hint={
                    isS3
                      ? t("The domain files are served from, for example a custom domain or CDN in front of the bucket.")
                      : kind === "sftp"
                        ? t("The web address a web server serves this folder from: SFTP itself has no links. A file’s path in the folder is added to it for its link.")
                        : isSsh || isFtp
                          ? t("The web address a web server serves this folder from: {0} itself has no links. A file’s path in the folder is added to it for its link.", providerName(preset, t))
                        : t("The web address this folder is served from. A file’s path in the folder is added to it for its link.")
                  }
                >
                  <Input
                    value={publicBaseURL}
                    placeholder="img.example.com"
                    spellCheck={false}
                    onChange={(_, data) => {
                      setPublicBaseURL(data.value);
                      setTestResult(null);
                      setTestError(null);
                    }}
                  />
                </Field>
              </div>

              </>
              )}
              </div>

              <div className="form-pane" hidden={!showsPane("objectPath")}>
              <Text weight="semibold" className="form-heading">
                {isHttp || kind === "immich" ? t("File Name") : t("Object Path")}
              </Text>
              <div className="form-group">
                <Field
                  label={isHttp || kind === "immich" ? t("File Name") : t("Object Path")}
                  hint={
                    <>
                      {t("Variables: {year} {month} {day} {date} {time} {filename} {uuid} {random} {short} {ext} {md5} {sha256} {folder} {subpath}")}
                      <br />
                      {"{short}"}: {t("a random 7-character code, such as A7kdP2x")}
                      <br />
                      {"{md5}"}: {t("MD5 of the file’s contents")} · {"{sha256}"}: {t("SHA-256 of the file’s contents")}
                      <br />
                      {"{folder}"}: {t("the watched folder’s name")} · {"{subpath}"}: {t("the file’s folder inside it")}
                      <br />
                      {t("{short} makes links shorter, not private. For private sharing, keep the bucket private and copy temporary links.")}
                    </>
                  }
                >
                  <div className="inline-row">
                    <Input
                      className="grow"
                      value={objectPathTemplate}
                      spellCheck={false}
                      onChange={(_, data) => setObjectPathTemplate(data.value)}
                    />
                    <Menu>
                      <MenuTrigger disableButtonEnhancement>
                        <Button icon={<ChevronDownRegular />} iconPosition="after">
                          {t("Presets")}
                        </Button>
                      </MenuTrigger>
                      <MenuPopover>
                        <MenuList>
                          <MenuItem onClick={() => setObjectPathTemplate(cleanURLTemplate)}>{t("Clean URL (Recommended)")}</MenuItem>
                          <MenuItem onClick={() => setObjectPathTemplate(defaultObjectPathTemplate)}>{t("Short with Date")}</MenuItem>
                          <MenuItem onClick={() => setObjectPathTemplate("{filename}.{ext}")}>{t("Original File Name")}</MenuItem>
                        </MenuList>
                      </MenuPopover>
                    </Menu>
                  </div>
                </Field>
                {cleanURLSuggestionHost && (
                  <MessageBar intent="info" layout="multiline">
                    <MessageBarBody>
                      <MessageBarTitle>{t("Make your links cleaner.")}</MessageBarTitle>
                      {t("Use {short} to create links like {0}.", `${cleanURLSuggestionHost}/A7kdP2x.png`)}
                    </MessageBarBody>
                    <MessageBarActions
                      containerAction={
                        <Button
                          appearance="transparent"
                          aria-label={t("Dismiss")}
                          title={t("Dismiss")}
                          icon={<DismissRegular />}
                          onClick={() => {
                            setCleanURLSuggestionDismissed(true);
                            if (existing) dismissCleanURLSuggestion(existing.id);
                          }}
                        />
                      }
                    >
                      <Button size="small" onClick={() => setObjectPathTemplate(cleanURLTemplate)}>
                        {t("Use Clean URL")}
                      </Button>
                    </MessageBarActions>
                  </MessageBar>
                )}
              </div>
              </div>

              <div className="form-pane" hidden={!showsPane("uploadDefaults")}>
              {capabilities.expiryRules && (
                <>
                  <Text weight="semibold" className="form-heading">
                    {t("Auto-delete")}
                  </Text>
                  <div className="form-group">
                    <Text size={200} className="secondary">
                      {t("Uploads with “Delete after” turned on are removed by lifecycle rules in the bucket.")}
                    </Text>
                    <ExpiryRulesState check={rulesCheck} />
                    {rulesError && (
                      <Text size={200} className="text-error">
                        {rulesError}
                      </Text>
                    )}
                    <div className="inline-row">
                      <Button
                        size="small"
                        disabled={isCheckingRules}
                        icon={isCheckingRules ? <Spinner size="tiny" /> : undefined}
                        onClick={setUpRules}
                      >
                        {isCheckingRules ? t("Checking…") : rulesCheck ? t("Check Again") : t("Set Up")}
                      </Button>
                      {rulesCheck?.status.kind === "active" && (
                        <Button size="small" disabled={isCheckingRules} onClick={() => setIsConfirmingTurnOff(true)}>
                          {t("Turn Off…")}
                        </Button>
                      )}
                      {rulesCheck && (
                        <Text size={200} className="secondary">
                          {t("Last checked {0}", formatDateTime(rulesCheck.checkedAt, locale))}
                        </Text>
                      )}
                    </div>
                  </div>
                </>
              )}
              </div>

              <div className="form-pane" hidden={!showsPane("uploadDefaults")}>
              <Text weight="semibold" className="form-heading">
                {t("Upload Defaults")}
              </Text>
              <div className="form-group">
                <Field label={t("Copy as")}>
                  <Select
                    value={outputMode ?? ""}
                    onChange={(_, data) => setOutputMode((data.value || null) as OutputMode | null)}
                  >
                    <option value="">{t("Same as Settings")}</option>
                    <option value="url">URL</option>
                    <option value="markdown">Markdown</option>
                    <option value="html">HTML</option>
                    <option value="custom">{t("Custom")}</option>
                  </Select>
                </Field>
                {capabilities.temporaryLinks && (
                  <Field label={t("Link")} hint={longLinkDays !== null ? t("Share pages still use links valid for 7 days.") : undefined}>
                    <Select
                      value={longLinkDays !== null ? `edge${longLinkDays}` : String(temporaryLink ?? "")}
                      onChange={(_, data) => {
                        if (data.value.startsWith("edge")) {
                          setLongLinkDays(Number(data.value.slice(4)));
                          setTemporaryLink(604_800);
                        } else {
                          setLongLinkDays(null);
                          setTemporaryLink(data.value ? Number(data.value) : null);
                        }
                      }}
                    >
                      <option value="">{temporaryLinkLabel(null, t)}</option>
                      {temporaryLinkDurations.map((seconds) => (
                        <option key={seconds} value={seconds}>
                          {temporaryLinkLabel(seconds, t)}
                        </option>
                      ))}
                      {existing?.edge &&
                        edgeLinkDays.map((days) => (
                          <option key={`edge${days}`} value={`edge${days}`}>
                            {edgeLinkLabel(days, t)}
                          </option>
                        ))}
                    </Select>
                  </Field>
                )}
                <Field
                  label={t("Link to copy")}
                  hint={copiedLink === "best" ? undefined : t("No short link is made for uploads here. Hold Shift while uploading to copy another link once (Settings › General).")}
                >
                  <Select value={copiedLink} onChange={(_, data) => setCopiedLink(data.value as CopiedLink)}>
                    {copiedLinks.map((choice) => (
                      <option key={choice} value={choice}>
                        {t(copiedLinkLabels[choice])}
                      </option>
                    ))}
                  </Select>
                </Field>
                {capabilities.expiryRules && (
                  <Field label={t("Delete after")}>
                    <Select
                      value={String(expiryDays)}
                      disabled={rulesCheck?.status.kind !== "active"}
                      onChange={(_, data) => setExpiryDays(Number(data.value))}
                    >
                      <option value="0">{t("Off")}</option>
                      {(rulesCheck?.status.kind === "active" ? expiryChoices(activeExpiryDurations(rulesCheck), expiryDays) : expiryDurations).map((days) => (
                        <option key={days} value={days}>
                          {durationLabel(days, t)}
                        </option>
                      ))}
                    </Select>
                  </Field>
                )}
                <Field
                  label={t("Image metadata")}
                  hint={imageMetadata === "keepAll" ? undefined : t("Videos (MOV, MP4) are uploaded with their location.")}
                >
                  <Select value={imageMetadata} onChange={(_, data) => setImageMetadata(data.value as ImageMetadataPolicy)}>
                    {imageMetadataPolicies.map((policy) => (
                      <option key={policy} value={policy}>
                        {imageMetadataLabel(policy, t)}
                      </option>
                    ))}
                  </Select>
                </Field>
                <Field label={t("Folders")}>
                  <Select value={folderUpload} onChange={(_, data) => setFolderUpload(data.value as FolderUploadMode)}>
                    {folderUploadModes.map((mode) => (
                      <option key={mode} value={mode}>
                        {mode === "zip" ? t("Upload as ZIP") : t("Keep folder structure")}
                      </option>
                    ))}
                  </Select>
                </Field>
                <Text size={200} className="secondary">
                  {t(
                    "Applied whenever this destination is picked. Add one destination per kind of file, such as Builds, Logs or Screenshots, each with its own path and defaults. A temporary link stops working after the time you pick and works for private buckets too. Image metadata applies to photos: Remove location drops the GPS position, Remove all also drops the camera, date and other details. A folder is uploaded as one ZIP file, or file by file with its subfolders.",
                  )}
                </Text>
              </div>
              </div>

              <div className="form-pane" hidden={!showsPane("encryption")}>
              {capabilities.sharePages && (
              <>
              <Text weight="semibold" className="form-heading">
                {t("Share Page")}
              </Text>
              <div className="form-group">
                <Switch label={t("Share Page")} checked={sharePage} onChange={(_, data) => setSharePage(data.checked)} />
                <Text size={200} className="secondary">
                  {t(
                    "Copies a link to a page with a preview and a download button, written next to the file in your bucket. Slack, Discord, iMessage and X show a card for it.",
                  )}
                </Text>
                {sharePage && <SharePageWarnings publicBaseURL={publicBaseURL} bucket={bucket} encrypted={false} />}
                <Field label={t("Encryption")}>
                  <Select value={encryption ?? ""} onChange={(_, data) => setEncryption((data.value || null) as EncryptionMode | null)}>
                    <option value="">{t("Off")}</option>
                    <option value="link">{t("Key in the Link")}</option>
                    <option value="password">{t("Ask for a Password")}</option>
                  </Select>
                </Field>
                <Text size={200} className="secondary">
                  {t(
                    "Files are encrypted on this device before they’re uploaded. The link opens a page that decrypts them in the browser; your storage provider only ever sees noise.",
                  )}
                </Text>
                {encryption === "link" && (
                  <Text size={200} className="secondary">
                    {t("Anyone with the link can open the file.")}
                  </Text>
                )}
                {encryption === "password" && (
                  <Text size={200} className="secondary">
                    {t("Aktar asks for a password for each upload. Share it separately; the link alone doesn’t open the file.")}{" "}
                    {t("Uploads from watched folders, the local API and file requests use a key in the link instead.")}
                  </Text>
                )}
                {encryption && <SharePageWarnings publicBaseURL={publicBaseURL} bucket={bucket} encrypted />}
              </div>

              </>
              )}
              </div>
              <div className="form-pane" hidden={!showsPane("pageLook")}>
              {writesPages && <PageLookFormSection draft={pageLook} onChange={setPageLook} />}
              </div>
              <div className="form-pane" hidden={!showsPane("uploadDefaults")}>
              {capabilities.keys && capabilities.copy && (
              <>
              <Text weight="semibold" className="form-heading">
                {t("Trash")}
              </Text>
              <div className="form-group">
                <Switch label={t("Keep Deleted Files for 30 Days")} checked={trash} onChange={(_, data) => setTrash(data.checked)} />
                <Text size={200} className="secondary">
                  {t("Deleted files go to a trash folder in your bucket first, so you can restore them with the same link.")}
                </Text>
                {trash && existing && usesTrash(existing) && !settings?.trashRules?.includes(existing.id) && (
                  <Text size={200} className="secondary">
                    {t("This key can't set a lifecycle rule, so Aktar empties the trash itself while it's running.")}
                  </Text>
                )}
              </div>

              </>
              )}
              </div>
              <div className="form-pane" hidden={!showsPane("copies")}>
              <CopiesFormSection
                candidates={copyCandidates(allDestinations ?? [], existing?.id ?? null, Boolean(capabilities.sharePages && encryption))}
                encrypted={Boolean(capabilities.sharePages && encryption)}
                hasOthers={(allDestinations ?? []).some((destination) => destination.id !== existing?.id)}
                mirrors={mirrors}
                fallback={fallback}
                onMirrorsChange={setMirrors}
                onFallbackChange={setFallback}
              />
              </div>
              <div className="form-pane" hidden={!showsPane("useFor")}>
              <Text weight="semibold" className="form-heading">
                {t("Use For")}
              </Text>
              <div className="form-group">
                <div className="inline-row wrap">
                  {fileKinds.map((kind) => (
                    <Checkbox
                      key={kind}
                      label={fileKindLabel(kind, t)}
                      checked={useForKinds.includes(kind)}
                      onChange={(_, data) =>
                        setUseForKinds((kinds) => (data.checked ? [...kinds, kind] : kinds.filter((other) => other !== kind)))
                      }
                    />
                  ))}
                </div>
                <Field label={t("Extensions")} validationMessage={extensionsProblem ?? undefined}>
                  <Input value={useForExtensions} placeholder="dmg, zip" spellCheck={false} onChange={(_, data) => setUseForExtensions(data.value)} />
                </Field>
                <Text size={200} className="secondary">
                  {isLinux
                    ? t(
                        "When an upload doesn’t name a destination (the clipboard shortcut, the panel, the file manager, the local API), files of these types come here instead of the default destination. An extension listed here wins over a type.",
                      )
                    : t(
                        "When an upload doesn’t name a destination (the clipboard shortcut, the panel, File Explorer, the local API), files of these types come here instead of the default destination. An extension listed here wins over a type.",
                      )}
                </Text>
              </div>
              </div>

              <div className="form-pane" hidden={!showsPane("shortcut")}>
              <Text weight="semibold" className="form-heading">
                {t("Keyboard Shortcut")}
              </Text>
              <div className="form-group">
                <div className="inline-row">
                  <Text className="grow">{t("Upload clipboard here")}</Text>
                  <ShortcutRecorder value={shortcut} error={shortcutError} onChange={changeShortcut} />
                </div>
                <Text size={200} className="secondary">
                  {t("Uploads what’s on the clipboard to this destination, whatever “Use for” says. Kept on this PC only.")}
                </Text>
              </div>
              </div>

              <div className="form-pane" hidden={!showsPane("processing")}>
              <Text weight="semibold" className="form-heading">
                {t("Image Processing")}
              </Text>
              <div className="form-group">
                <Field label={t("Format")}>
                  <Select value={imageFormat} onChange={(_, data) => setImageFormat(data.value as ImageFormat)}>
                    {imageFormats.map((format) => (
                      <option key={format} value={format}>
                        {format === "original" ? t("Keep Original") : { webp: "WebP", avif: "AVIF", jpeg: "JPEG", png: "PNG" }[format]}
                      </option>
                    ))}
                  </Select>
                </Field>
                <Field label={t("Compression")}>
                  <Select
                    value={String(imageQuality ?? "")}
                    onChange={(_, data) => setImageQuality(data.value ? Number(data.value) : null)}
                  >
                    <option value="">{t("Off")}</option>
                    {imageQualities.map((quality) => (
                      <option key={quality} value={quality}>
                        {compressionLabel(quality, t)}
                      </option>
                    ))}
                  </Select>
                </Field>
                <Field label={t("Resize")}>
                  <Select
                    value={String(imageMaxLongEdge ?? "")}
                    onChange={(_, data) => setImageMaxLongEdge(data.value ? Number(data.value) : null)}
                  >
                    <option value="">{t("Off")}</option>
                    {imageSizes.map((size) => (
                      <option key={size} value={size}>
                        {t("Longest side {0} px", size)}
                      </option>
                    ))}
                  </Select>
                </Field>
              </div>
              </div>
              <div className="form-pane" hidden={!showsPane("watermark")}>
              <div className="form-group">
                <Field label={t("Watermark")}>
                  <Select
                    value={watermarkKind}
                    onChange={(_, data) => setWatermarkKind(data.value as "off" | "text" | "logo")}
                  >
                    <option value="off">{t("Off")}</option>
                    <option value="text">{t("Text")}</option>
                    <option value="logo">{t("Logo")}</option>
                  </Select>
                </Field>
                {watermarkKind === "text" && (
                  <Field label={t("Text")}>
                    <Input
                      value={watermarkText}
                      maxLength={100}
                      placeholder={`© ${name.trim() || "Aktar"}`}
                      onChange={(_, data) => setWatermarkText(data.value)}
                    />
                  </Field>
                )}
                {watermarkKind === "logo" && (
                  <Field validationMessage={watermarkError ?? undefined}>
                    <div className="inline-row">
                      {watermarkLogo && (
                        <img className="watermark-logo" src={`data:image/png;base64,${watermarkLogo}`} alt="" />
                      )}
                      <span className="grow" />
                      <Button onClick={() => void chooseWatermarkLogo()}>{t("Choose Image…")}</Button>
                      {watermarkLogo && (
                        <Button
                          onClick={() => {
                            setWatermarkLogo(null);
                            setWatermarkLogoChange("");
                          }}
                        >
                          {t("Remove")}
                        </Button>
                      )}
                    </div>
                  </Field>
                )}
                {watermarkKind !== "off" && (
                  <>
                    <Field label={t("Position")}>
                      <Select
                        value={watermarkPosition}
                        onChange={(_, data) => setWatermarkPosition(data.value as WatermarkPosition)}
                      >
                        {watermarkPositions.map((position) => (
                          <option key={position} value={position}>
                            {watermarkPositionLabel(position, t)}
                          </option>
                        ))}
                      </Select>
                    </Field>
                    <Field label={t("Opacity")}>
                      <Select
                        value={String(watermarkOpacity)}
                        onChange={(_, data) => setWatermarkOpacity(Number(data.value))}
                      >
                        {watermarkOpacities.map((opacity) => (
                          <option key={opacity} value={opacity}>
                            {`${opacity}%`}
                          </option>
                        ))}
                      </Select>
                    </Field>
                    <Field label={t("Size")}>
                      <Select value={String(watermarkScale)} onChange={(_, data) => setWatermarkScale(Number(data.value))}>
                        <option value="10">{t("Small")}</option>
                        <option value="20">{t("Medium")}</option>
                        <option value="30">{t("Large")}</option>
                      </Select>
                    </Field>
                    <Text size={200} className="secondary">
                      {t("Drawn on photos before they're uploaded. The original on this device stays as it is.")}
                    </Text>
                  </>
                )}
                <Text size={200} className="secondary">
                  {t(
                    "Applies to JPEG, PNG, HEIC, WebP, TIFF and BMP photos and screenshots. GIFs, SVGs and files inside ZIPs are left as they are.",
                  )}
                </Text>
              </div>
              </div>

              <div className="form-pane" hidden={!showsPane("processing")}>
              <Text weight="semibold" className="form-heading">
                {t("Video and Audio")}
              </Text>
              <div className="form-group">
                <Field label={t("Video")}>
                  <Select value={videoFormat} onChange={(_, data) => setVideoFormat(data.value as "original" | "mp4")}>
                    <option value="original">{t("Original")}</option>
                    <option value="mp4">{t("MP4 (H.264)")}</option>
                  </Select>
                </Field>
                <Field label={t("Audio")}>
                  <Select value={audioFormat} onChange={(_, data) => setAudioFormat(data.value as "original" | "wav")}>
                    <option value="original">{t("Original")}</option>
                    <option value="wav">{t("WAV")}</option>
                  </Select>
                </Field>
                <Text size={200} className="secondary">
                  {t(
                    "MOV, M4V and HEVC videos become MP4 files that play everywhere; MP4s with H.264 stay as they are. AIFF and CAF audio becomes WAV. Replacing a file keeps its format.",
                  )}
                </Text>
              </div>

              <Text weight="semibold" className="form-heading">
                {t("Thumbnails")}
              </Text>
              <div className="form-group">
                <Field label={t("Thumbnails")}>
                  <Select value={thumbnailMode} onChange={(_, data) => setThumbnailMode(data.value as ThumbnailMode)}>
                    {thumbnailModes
                      .filter((mode) => mode !== "bucket" || capabilities.bucketThumbnails || thumbnailMode === "bucket")
                      .map((mode) => (
                      <option key={mode} value={mode}>
                        {thumbnailModeLabel(mode, t)}
                      </option>
                    ))}
                  </Select>
                </Field>
                {thumbnailMode === "bucket" && (
                  <Field label={t("Folder")} validationMessage={prefixProblem ?? undefined}>
                    <Input
                      value={thumbnailPrefix}
                      placeholder={defaultThumbnailPrefix}
                      onChange={(_, data) => setThumbnailPrefix(data.value)}
                    />
                  </Field>
                )}
                <Text size={200} className="secondary">
                  {thumbnailMode === "off"
                    ? t("No thumbnails are made or downloaded for this destination. History and the bucket view show file icons.")
                    : thumbnailMode === "local"
                      ? t(
                          "Thumbnails of photos, videos, PDFs and documents are made on this PC and kept only here. Files already in the bucket get one when they’re shown, if they’re under 25 MB.",
                        )
                      : t(
                          "Thumbnails are also saved in your bucket, in this folder, so your other devices can show them. Each one is deleted, moved or expires along with its file. Use a folder only for thumbnails: it’s hidden in the bucket view.",
                        )}
                </Text>
              </div>
              </div>

              {capabilities.keys && (
              <>
              <div className="form-pane" hidden={!showsPane("replacing")}>
              <Text weight="semibold" className="form-heading">
                {t("Replacing Files")}
              </Text>
              <div className="form-group">
                <Switch label={t("Short cache time")} checked={shortCache} onChange={(_, data) => setShortCache(data.checked)} />
                <Field label={t("Cloudflare Zone ID")} validationMessage={zoneProblem ?? undefined}>
                  <Input
                    value={cloudflareZoneId}
                    placeholder={t("Optional")}
                    spellCheck={false}
                    onChange={(_, data) => setCloudflareZoneId(data.value)}
                  />
                </Field>
                <Field label={t("Cloudflare API Token")}>
                  <div className="inline-row">
                    <Input
                      className="grow"
                      type="password"
                      value={cloudflareToken}
                      placeholder={hasSavedToken && !removeToken ? t("Unchanged") : t("Optional")}
                      autoComplete="off"
                      onChange={(_, data) => {
                        setCloudflareToken(data.value);
                        setTokenCheck(null);
                      }}
                    />
                    <Button
                      size="small"
                      disabled={tokenCheck?.kind === "checking" || (cloudflareToken.trim() === "" && (!hasSavedToken || removeToken))}
                      onClick={checkToken}
                    >
                      {t("Check")}
                    </Button>
                    {hasSavedToken && !removeToken && cloudflareToken === "" && (
                      <Button size="small" appearance="subtle" onClick={() => setRemoveToken(true)}>
                        {t("Remove")}
                      </Button>
                    )}
                  </div>
                </Field>
                {tokenCheck?.kind === "checking" && (
                  <Text size={200} className="secondary">
                    {t("Checking…")}
                  </Text>
                )}
                {tokenCheck?.kind === "passed" && (
                  <Text size={200} className="text-success">
                    {t("Cloudflare accepts this token")}
                  </Text>
                )}
                {tokenCheck?.kind === "failed" && (
                  <Text size={200} className="text-error">
                    {tokenCheck.message}
                  </Text>
                )}
                <Text size={200} className="secondary">
                  {t(
                    "Replace File writes a new file at the same key, so its link keeps working. Short cache time sends every upload here with a one-minute cache time, so a replaced file shows up everywhere within about a minute. With a Cloudflare zone ID and an API token that can purge its cache (Zone > Cache Purge), Aktar clears the old version from Cloudflare right away.",
                  )}
                </Text>
              </div>
              </div>

              {isS3 && (
                <div className="form-pane" hidden={!showsPane("edge")}>
                  <EdgeFormSection destinationId={existing?.id ?? null} />
                </div>
              )}

              <div className="form-pane" hidden={!showsPane("shortLinks")}>
              <ShortLinksFormSection
                state={shortLinks}
                onChange={setShortLinks}
                destinationId={existing?.id ?? null}
                savedTokenProvider={savedShortLinkProvider}
              />
              </div>

              </>
              )}
              <div className="form-pane" hidden={!showsPane("beforeUpload")}>
              <Text weight="semibold" className="form-heading">
                {t("Before Upload")}
              </Text>
              <div className="form-group">
                <Text size={200} className="secondary">
                  {t(
                    "Runs on a copy of each file before it’s uploaded here (not a watched folder’s files or a replace), with the copy’s path, the file name and the destination as its arguments. Exit 0 to upload the copy as the script left it; print a new name on the first line to rename it. Any other exit code stops the upload, with the last line of standard error as the reason. It gets 30 seconds.",
                  )}
                </Text>
                <div className="inline-row">
                  <Text className="ellipsis" title={beforeUploadScript ?? undefined}>
                    {beforeUploadScript ?? t("None")}
                  </Text>
                  <Button
                    size="small"
                    onClick={async () => {
                      const hook = await api.pickWatchScript().catch(() => null);
                      if (hook) setBeforeUploadScript(hook.target);
                    }}
                  >
                    {t("Choose…")}
                  </Button>
                  {beforeUploadScript && (
                    <Button size="small" appearance="subtle" onClick={() => setBeforeUploadScript(null)}>
                      {t("Remove")}
                    </Button>
                  )}
                </div>
              </div>
              </div>

              <div className="form-pane" hidden={!showsPane("afterUpload")}>
              <Text weight="semibold" className="form-heading">
                {t("After Upload")}
              </Text>
              <div className="form-group">
                <HookEditor
                  hooks={hooks}
                  description={t(
                    "Runs after each upload to this destination and each replace, except a watched folder’s files, which run their folder’s own Automation. A webhook gets the upload as JSON. A script gets the same JSON on standard input, with the link, the key, the file and the destination as its arguments.",
                  )}
                  onChange={setHooks}
                  test={(hook) => api.testDestinationHook(currentConfig(), hook)}
                  onError={setHookError}
                />
                {hookError && (
                  <Text size={200} className="text-error">
                    {hookError}
                  </Text>
                )}
              </div>
              </div>

              <div className="form-pane" hidden={!showsPane("essentials")}>
              <div ref={testOutcome}>
                <ConnectionTestResult result={testResult} error={testError} kind={kind} showsUntested={!isTesting} capabilities={capabilities} />
                {offersBucketCheck && testResult && isS3 && (
                  <div className="bucket-check-offer">
                    <Text size={200}>{t("Check the bucket for public listing, open CORS rules and missing cleanup rules?")}</Text>
                    <Button size="small" onClick={() => setIsCheckingBucket(true)}>
                      {t("Check Bucket")}
                    </Button>
                  </div>
                )}
              </div>
              </div>
              {saveError && (
                <Text size={200} className="text-error">
                  {saveError}
                </Text>
              )}
              </div>
              </div>
            </DialogContent>
            <DialogActions position="start">
              <Button
                appearance="secondary"
                disabled={isTesting || !canTest}
                icon={isTesting ? <Spinner size="tiny" /> : undefined}
                onClick={() => {
                  setTab("essentials");
                  void test();
                }}
              >
                {isTesting ? t("Testing…") : t("Test Connection")}
              </Button>
              {isS3 && (
                <Button appearance="secondary" disabled={isTesting || !canTest} onClick={() => setIsCheckingBucket(true)}>
                  {t("Check Bucket")}
                </Button>
              )}
            </DialogActions>
            <DialogActions position="end">
              <Button appearance="secondary" onClick={onCancel}>
                {t("Cancel")}
              </Button>
              <Button appearance="primary" type="submit" disabled={!canSave || isSaving}>
                {t("Save")}
              </Button>
            </DialogActions>
          </DialogBody>
        </form>
        {isS3 && (
          <BucketCheckDialog
            open={isCheckingBucket}
            config={currentConfig()}
            credentials={credentials()}
            onSetUpExpiryRules={setUpRules}
            onClose={() => setIsCheckingBucket(false)}
          />
        )}
        <ConfirmDialog
          open={isConfirmingTurnOff}
          title={t("Turn off auto-delete for this destination?")}
          message={t(
            "“Delete after” won't be offered for this destination. Files already under tmp/ are still deleted on schedule while the bucket keeps Aktar's rules; removing the rules keeps those files for good.",
          )}
          alternative={{ label: t("Turn Off"), onSelect: () => turnOffRules(false) }}
          confirmLabel={t("Turn Off and Remove Rules")}
          destructive
          onConfirm={() => turnOffRules(true)}
          onCancel={() => setIsConfirmingTurnOff(false)}
        />
        <ConfirmDialog
          open={oldThumbnailPrefix !== null}
          title={t("Delete the thumbnails already in the bucket?")}
          message={t(
            "Thumbnails saved in {0} stay in the bucket unless you delete them. Your files aren’t affected.",
            oldThumbnailPrefix ?? "",
          )}
          alternative={{ label: t("Keep Them"), onSelect: () => void save(false) }}
          confirmLabel={t("Delete Thumbnails")}
          destructive
          onConfirm={() => void save(true)}
          onCancel={() => setOldThumbnailPrefix(null)}
        />
        <ConfirmDialog
          open={prefixesInUse !== null}
          title={t("Files already in these folders will be deleted")}
          message={t(
            "{0} already hold files. Once the rules are set up, the bucket deletes them too when they're older than the folder's number of days.",
            (prefixesInUse ?? []).join(", "),
          )}
          confirmLabel={t("Set Up Anyway")}
          destructive
          onConfirm={applyRules}
          onCancel={() => setPrefixesInUse(null)}
        />
      </DialogSurface>
    </Dialog>
  );
}

export function fileKindLabel(kind: FileKind, t: Translate) {
  switch (kind) {
    case "image":
      return t("Images");
    case "video":
      return t("Videos");
    case "audio":
      return t("Audio");
    case "document":
      return t("Documents");
    case "archive":
      return t("Archives");
  }
}

function thumbnailModeLabel(mode: ThumbnailMode, t: Translate) {
  switch (mode) {
    case "off":
      return t("Off");
    case "local":
      return t("On This PC");
    case "bucket":
      return t("In the Bucket");
  }
}

function compressionLabel(quality: number, t: Translate) {
  switch (quality) {
    case 90:
      return t("Light (90%)");
    case 80:
      return t("Medium (80%)");
    default:
      return t("Strong (65%)");
  }
}

function imageMetadataLabel(policy: ImageMetadataPolicy, t: Translate) {
  switch (policy) {
    case "removeLocation":
      return t("Remove location");
    case "removeAll":
      return t("Remove all");
    case "keepAll":
      return t("Keep all");
  }
}

/** Whether the bucket deletes expiring uploads itself, and if the key
 * can't set that up, how to do it by hand. */
function ExpiryRulesState({ check }: { check: ExpiryRulesCheck | null }) {
  const { t, language } = useI18n();
  if (!check) {
    return (
      <Text size={200} className="secondary">
        {t("Not set up yet.")}
      </Text>
    );
  }
  if (check.status.kind === "active") {
    const active = activeExpiryDurations(check);
    const missing = expiryDurations.filter((days) => !active.includes(days));
    return (
      <div className="expiry-rules-help">
        <Text size={200} className="text-success">
          {t("Lifecycle rules are set up.")}
        </Text>
        {missing.length > 0 && (
          <Text size={200} className="secondary">
            {t("Not set up on this bucket yet: {0}. Check Again adds them.", durationsLabel(missing, language, t))}
          </Text>
        )}
      </div>
    );
  }
  return (
    <div className="expiry-rules-help">
      <Text size={200} className="text-warning" title={check.status.message}>
        {rulesStatusMessage(check.status.kind, t)}
      </Text>
      {check.status.kind === "denied" && (
        <Text size={200} className="secondary">
          {expiryRulesExplanation(t)}
        </Text>
      )}
    </div>
  );
}

/** Where the clean URL note's dismissal is kept, per destination. */
function cleanURLSuggestionKey(id: string) {
  return `cleanURLSuggestionDismissed.${id}`;
}

function isCleanURLSuggestionDismissed(id: string) {
  try {
    return localStorage.getItem(cleanURLSuggestionKey(id)) === "1";
  } catch {
    return false;
  }
}

function dismissCleanURLSuggestion(id: string) {
  try {
    localStorage.setItem(cleanURLSuggestionKey(id), "1");
  } catch {
    // Shown again next time; nothing else depends on it.
  }
}

/** Where a share page is served from matters (docs/share-pages.md): r2.dev
 * is rate limited and filtered, and a path-style URL shares one web
 * address with everything else on the server. */
function SharePageWarnings({ publicBaseURL, bucket, encrypted }: { publicBaseURL: string; bucket: string; encrypted: boolean }) {
  const { t } = useI18n();
  const { host, pathStyle } = sharePageHost(publicBaseURL, bucket);
  return (
    <>
      {!encrypted && host.endsWith(".r2.dev") && (
        <MessageBar intent="warning">
          <MessageBarBody>{t("r2.dev links are rate limited and some filters block HTML pages on them. A custom domain works better.")}</MessageBarBody>
        </MessageBar>
      )}
      {pathStyle && (
        <MessageBar intent="warning">
          <MessageBarBody>
            {encrypted
              ? t("Encrypted links need their own domain (or virtual-hosted URLs) to be safe here.")
              : t("Pages here share one web address with everything else on this server.")}
          </MessageBarBody>
        </MessageBar>
      )}
    </>
  );
}

/** The public base URL's host, and whether its path starts with the bucket
 * (path style, as with MinIO or B2's friendly URLs). */
export function sharePageHost(publicBaseURL: string, bucket: string) {
  try {
    const raw = publicBaseURL.trim();
    const url = new URL(raw.includes("://") ? raw : `https://${raw}`);
    const first = url.pathname.split("/").filter(Boolean)[0] ?? "";
    const name = bucket.trim();
    return { host: url.hostname.toLowerCase(), pathStyle: name !== "" && (first === name || (first === "file" && url.pathname.split("/").filter(Boolean)[1] === name)) };
  } catch {
    return { host: "", pathStyle: false };
  }
}

function watermarkPositionLabel(position: WatermarkPosition, t: Translate): string {
  switch (position) {
    case "topLeft":
      return t("Top Left");
    case "topRight":
      return t("Top Right");
    case "bottomLeft":
      return t("Bottom Left");
    case "bottomRight":
      return t("Bottom Right");
    case "center":
      return t("Center");
  }
}
