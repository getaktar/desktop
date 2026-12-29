// A stand-in for the Rust side, so the UI can be worked on in a regular
// browser on any OS: `pnpm dev:mock`, then open
// http://localhost:1420/#/library (or #/panel, #/settings, #/onboarding,
// #/update). Add ?lang=tr (etc.) before the # to preview a translation.
// Only loaded in mock mode; production builds drop it entirely.

import { emit } from "@tauri-apps/api/event";

import shortLinkProviders from "../../docs/short-link-providers.json";
import { kindOfPreset, presetCapabilities } from "../lib/api";
import { mockConvertFileSrc, mockIPC, mockWindows } from "@tauri-apps/api/mocks";

import type {
  SharedNote,
  BucketListing,
  CaptureToolStatus,
  DestinationConfig,
  EdgeNotify,
  EdgeLinkView,
  EdgeRecordViews,
  EdgeSendTo,
  Job,
  LocalApiState,
  NameRequest,
  QrMatrix,
  Settings,
  UpdateStatus,
  UploadRecord,
  WatchedFolder,
  WatchOverview,
} from "../lib/api";

// VITE_MOCK_SCENE=store: tidy sample data for Microsoft Store screenshots
// (one upload in progress, no errors, no update banner). VITE_MOCK_LANG sets
// the language where there's no ?lang= to read, e.g. in the real app's
// windows pointed at the mock dev server.
const storeScene = import.meta.env.VITE_MOCK_SCENE === "store";

const hour = 3_600_000;
// Edge links made on the mock Edge (`edge_limited_link`, E2 and E3).
const mockEdgeLinks: { recordId: string; link: EdgeLinkView }[] = [];
// Move and Keep Links on the mock Edge (`edge_move_start`, O4).
let mockMove: { sourceId: string; targetId: string; phase: "copying" | "finished"; startedAt: number; running: boolean } | null = null;
let mockMoveCancelled = false;
// Import from Another Service on the mock (`service_import_start`, N4).
let mockImportCancelled = false;
// "Also send to" on the mock Worker (`edge_save_notifications`).
let mockEdgeSendTo: EdgeSendTo = { url: null, format: "ntfy" };
// Comments and reactions on the mock Worker's pages (E4), by record id.
const mockEdgeFeedback: Record<string, { on: boolean; comments: { id: number; name: string; body: string; at: number }[] }> = {};
const now = Date.now();

const destinations: DestinationConfig[] = [
  {
    id: "D1",
    name: "Screenshots",
    preset: "cloudflareR2",
    accountID: "0123456789abcdef",
    endpoint: "https://0123456789abcdef.r2.cloudflarestorage.com",
    region: "auto",
    bucket: "screenshots",
    publicBaseURL: "img.example.com",
    objectPathTemplate: "{year}/{month}/{uuid}.{ext}",
    forcePathStyle: false,
    isDefault: true,
    // Aktar Edge in route mode, an update available (`edge_health`).
    edge: {
      url: "https://img.example.com",
      mode: "route",
      accountId: "0123456789abcdef",
      worker: "aktar-edge-screenshots",
      databaseId: "11111111-2222-3333-4444-555555555555",
      version: "0.9.0",
    },
  },
  {
    id: "D2",
    name: "Backups",
    preset: "backblazeB2",
    endpoint: "s3.us-west-004.backblazeb2.com",
    region: "us-west-004",
    bucket: "team-backups",
    publicBaseURL: "files.example.com",
    objectPathTemplate: "{date}/{filename}.{ext}",
    forcePathStyle: false,
    isDefault: false,
    imageProcessing: { format: "webp", quality: 80, maxLongEdge: 2560 },
    useFor: { kinds: ["archive"], extensions: ["dmg"] },
    hooks: [{ id: "H1", kind: "webhook", target: "https://hooks.example.com/aktar", enabled: true }],
  },
];

const photo = (id: number) => `https://picsum.photos/id/${id}/1200/800.jpg`;

let history: UploadRecord[] = [
  ["Screenshot 2026-09-28 at 10.14.png", photo(1015), "D1", "image/png", 482_113, now - 0.2 * hour],
  ["release-notes.md", "https://raw.githubusercontent.com/tauri-apps/tauri/dev/README.md", "D1", "text/markdown", 5_210, now - 2 * hour],
  ["mountains.jpg", photo(1018), "D1", "image/jpeg", 1_804_551, now - 26 * hour],
  ["invoice-0921.pdf", "https://www.w3.org/WAI/ER/tests/xhtml/testfiles/resources/pdf/dummy.pdf", "D2", "application/pdf", 13_264, now - 30 * hour],
  ["project-archive.zip", "https://files.example.com/2026-09-20/project-archive.zip", "D2", "application/zip", 48_220_113, now - 8 * 24 * hour],
  ["lake.jpg", photo(1036), "D1", "image/jpeg", 922_004, now - 40 * 24 * hour],
].map(([name, url, destinationId, mimeType, size, createdAt], index) => ({
  id: `R${index}`,
  localFilename: name as string,
  objectKey: `2026/09/${name}`,
  publicUrl: url as string,
  destinationId: destinationId as string,
  destinationName: destinations.find((d) => d.id === destinationId)!.name,
  mimeType: mimeType as string,
  byteSize: size as number,
  createdAt: createdAt as number,
  // Two expiring uploads (one about to go) outside the Store scene.
  expiresAt: storeScene ? null : index === 0 ? (createdAt as number) + 7 * 24 * hour : index === 2 ? now + 0.5 * hour : null,
  hasThumbnail: false,
  ...(index === 0 ? { source: "watchedFolder:W1", sourceName: "Screenshots" } : {}),
}));

/** ?archive fills the history with a few months of uploads over three
 * destinations, for the Library's layouts. */
const archiveScene = new URLSearchParams(window.location.search).has("archive");
if (archiveScene) {
  destinations.push({
    id: "D3",
    name: "Home NAS",
    preset: "webdav",
    endpoint: "https://nas.local/remote.php/dav",
    region: "",
    bucket: "",
    publicBaseURL: "https://nas.local/uploads",
    objectPathTemplate: "{year}/{month}/{short}.{ext}",
    forcePathStyle: false,
    isDefault: false,
  });
  const kinds: [string, string, number][] = [
    ["png", "image/png", 640_000],
    ["jpg", "image/jpeg", 1_400_000],
    ["mp4", "video/mp4", 28_000_000],
    ["pdf", "application/pdf", 220_000],
    ["mov", "video/quicktime", 48_000_000],
    ["md", "text/markdown", 4_000],
    ["zip", "application/zip", 140_000_000],
    ["png", "image/png", 310_000],
  ];
  const names = ["launch-hero", "Screen Recording", "design-review", "invoice-december", "onboarding-v2", "release-notes", "backup", "og-card", "palette", "app-icon", "demo-walkthrough", "pricing-table"];
  for (let index = 0; index < 64; index++) {
    const [extension, mimeType, size] = kinds[index % kinds.length];
    const destinationId = index % 5 === 3 ? "D2" : index % 7 === 4 ? "D3" : "D1";
    const createdAt = now - (3 + index * index * 0.9) * hour;
    const name = `${names[index % names.length]}${index >= names.length ? `-${index}` : ""}.${extension}`;
    history.push({
      id: `A${index}`,
      localFilename: name,
      objectKey: `2026/${String(new Date(createdAt).getMonth() + 1).padStart(2, "0")}/${name}`,
      publicUrl: mimeType.startsWith("image/") ? photo(10 + (index % 60)) : `https://files.example.com/${name}`,
      destinationId,
      destinationName: destinations.find((destination) => destination.id === destinationId)!.name,
      mimeType,
      byteSize: Math.round(size * (0.6 + ((index * 37) % 10) / 10)),
      createdAt,
      expiresAt: null,
      hasThumbnail: false,
    });
  }
  history.sort((a, b) => b.createdAt - a.createdAt);
}

let jobs: Job[] = storeScene
  ? [{ id: "J1", filename: "screen-recording.mp4", destinationId: "D1", destinationName: "Screenshots", state: { kind: "uploading", progress: 0.62, resuming: false } }]
  : [
      { id: "J1", filename: "screen-recording.mp4", destinationId: "D1", destinationName: "Screenshots", state: { kind: "uploading", progress: 0, resuming: false } },
      {
        id: "J3",
        filename: "disk-image.iso",
        destinationId: "D1",
        destinationName: "Screenshots",
        state: { kind: "uploading", progress: 0.41, resuming: true },
      },
      {
        id: "J4",
        filename: "Screenshot 2026-10-02 091233.png",
        destinationId: "D1",
        destinationName: "Screenshots",
        state: { kind: "uploading", progress: 0.3, resuming: false },
        source: "Screenshots",
      },
      {
        id: "J2",
        filename: "huge-export.csv",
        destinationId: "D1",
        destinationName: "Screenshots",
        state: { kind: "failed", message: "Could not authenticate. Check your Access Key ID and Secret Access Key." },
      },
      {
        id: "J5",
        filename: "demo-video.mp4",
        destinationId: "D1",
        destinationName: "Screenshots",
        state: { kind: "uploading", progress: 0.18, resuming: false },
        linkCopied: true,
      },
      {
        id: "J6",
        filename: "release-notes.pdf",
        destinationId: "D1",
        destinationName: "Screenshots",
        state: { kind: "offline", message: "Waiting for a connection" },
        linkCopied: true,
      },
      {
        id: "J7",
        filename: "logo.svg",
        destinationId: "D1",
        destinationName: "Screenshots",
        state: { kind: "uploading", progress: 0.5, resuming: false },
        downloading: true,
      },
    ];

let settings: Settings = {
  recording: {
    codec: "h264",
    frameRate: 60,
    quality: "standard",
    systemAudio: true,
    microphone: null,
    showsCursor: true,
    uploadWhileRecording: true,
    format: "video",
    gif: { frameRate: 15, width: 960, quality: "standard", loops: true },
    webcam: null,
    webcamSize: "medium",
    webcamShape: "round",
    webcamCorner: "bottomLeft",
    showClicks: false,
    highlightCursor: false,
    showKeystrokes: false,
    keystrokes: "shortcuts",
    keystrokesExplained: false,
  },
  outputMode: "url",
  customTemplate: "![{filename}]({url})",
  showNotification: true,
  closePanelAfterUpload: true,
  language: null,
  shortcut: "Ctrl+Shift+Alt+KeyU",
  renameShortcut: null,
  pasteShortcut: "Ctrl+Shift+Alt+KeyV",
  captureShortcut: null,
  capturePasteShortcut: null,
  undoShortcut: null,
  captureTool: "system",
  afterCapture: "upload",
  captureDelay: 0,
  keepCapturesDays: 30,
  checkSensitiveInfo: true,
  checkLinksDaily: true,
  keepPanelReady: false,
  reuseDuplicateLinks: true,
  copyLinkRightAway: true,
  localApiEnabled: true,
  localApiPort: 47913,
  autoCheckUpdates: true,
  autoInstallUpdates: false,
  deleteAfterDays: storeScene ? 0 : 7,
  // The default destination has the rules; the other one doesn't yet.
  expiryRules: storeScene ? undefined : { D1: { status: { kind: "active" }, checkedAt: Date.now() - 3 * hour } },
};

const localApi: LocalApiState = {
  enabled: true,
  port: 47913,
  token: "example-token-not-real",
  status: { kind: "running" },
  tokens: [
    { id: "4f1c2a9be0d34a51", name: "Default", access: "full", createdAt: null, lastUsedAt: new Date(Date.now() - 3 * hour).toISOString(), isDefault: true },
    { id: "9a7e03c1d2b84f66", name: "Obsidian", access: "full", createdAt: new Date(Date.now() - 48 * hour).toISOString(), lastUsedAt: null, isDefault: false },
  ],
  keepAccessLog: true,
};

/** ?view=grid opens the Library in that layout (its Default view). */
const viewParam = new URLSearchParams(window.location.search).get("view");
if (viewParam) settings = { ...settings, libraryView: viewParam };

const update: UpdateStatus = storeScene
  ? { kind: "idle" }
  : { kind: "available", version: "0.2.0", notes: "Faster uploads and a new bucket search." };

function listing(prefix: string, recursive: boolean): BucketListing {
  const objects = [
    { key: "2026/09/cover.png", size: 381_220, lastModified: now - 3 * hour },
    { key: "2026/09/notes.md", size: 2_048, lastModified: now - 5 * hour },
    { key: "2026/09/report.pdf", size: 734_003, lastModified: now - 50 * hour },
    { key: "2026/08/archive.zip", size: 12_004_331, lastModified: now - 30 * 24 * hour },
    { key: "readme.txt", size: 912, lastModified: now - 90 * 24 * hour },
  ];
  if (recursive) {
    return { prefix, folders: ["2026/", "2026/09/", "2026/08/"], objects: objects.filter((o) => o.key.startsWith(prefix)), nextContinuationToken: null };
  }
  const direct = objects.filter((o) => o.key.startsWith(prefix) && !o.key.slice(prefix.length).includes("/"));
  const folders = [
    ...new Set(
      objects
        .filter((o) => o.key.startsWith(prefix) && o.key.slice(prefix.length).includes("/"))
        .map((o) => prefix + o.key.slice(prefix.length).split("/")[0] + "/"),
    ),
  ];
  return { prefix, folders, objects: direct, nextContinuationToken: null };
}

/** ?nowatch starts without watched folders, to see the empty state. */
const watchedBase = (id: string, name: string, path: string): WatchedFolder => ({
  id,
  name,
  path,
  enabled: true,
  preset: null,
  destinationID: null,
  pathTemplate: null,
  subfolders: "ignore",
  filter: { kind: "all", include: [], exclude: [], minBytes: null, maxBytes: null },
  includeCloudOnly: false,
  modified: "ignore",
  afterUpload: "keep",
  onDelete: "keep",
  confirmDelete: true,
  clipboard: "none",
  notifications: "grouped",
  temporaryLink: null,
  expiryDays: null,
  hooks: [],
  addedAt: new Date(now - 24 * hour).toISOString(),
});

let watched: WatchOverview = {
  paused: false,
  pauseReason: null,
  pausedUntil: null,
  pauseOnBattery: false,
  pauseOnMetered: true,
  folders: new URLSearchParams(window.location.search).has("nowatch")
    ? []
    : [
        {
          ...watchedBase("W1", "Screenshots", "C:\\Users\\you\\Pictures\\Screenshots"),
          preset: "screenshots",
          onDelete: "deleteRemote",
          filter: { kind: "screenshots", include: [], exclude: [], minBytes: null, maxBytes: null },
          clipboard: "copyLink",
          notifications: "each",
          status: "watching",
          waiting: 1,
          uploading: 1,
          failed: 0,
          awaitingConfirmation: 0,
          deleting: 0,
          awaitingDeleteConfirmation: storeScene ? 0 : 1,
          awaitingDeleteName: "Screenshot 2026-10-01 181512.png",
          lastUploadAt: now - 0.2 * hour,
          lastError: null,
        },
        {
          ...watchedBase("W2", "Exports", "D:\\Projects\\Client Work\\2026\\Quarterly Reports\\Exports"),
          destinationID: "D2",
          subfolders: "keepStructure",
          afterUpload: "moveToUploaded",
          hooks: [{ id: "H1", kind: "webhook", target: "https://hooks.example.com/aktar", enabled: true }],
          status: "watching",
          waiting: 0,
          uploading: 0,
          failed: storeScene ? 0 : 2,
          awaitingConfirmation: storeScene ? 0 : 312,
          deleting: 0,
          awaitingDeleteConfirmation: 0,
          lastUploadAt: now - 26 * hour,
          lastError: storeScene ? null : "Upload interrupted. The connection stopped responding.",
        },
      ],
};

function setWatched(change: Partial<WatchOverview>) {
  watched = { ...watched, ...change };
  window.setTimeout(() => emit("watched-changed"), 0);
  return null;
}

let mockRequests: Array<Record<string, unknown>> = [];

// MARK: - Library (docs/library.md): tags, collections, star, note, search

type MockGroup = { id: string; kind: "tag" | "collection"; name: string; color: string | null };
let mockGroups: MockGroup[] = [
  { id: "T1", kind: "tag", name: "Bug Report", color: "red" },
  { id: "T2", kind: "tag", name: "Design", color: "blue" },
  { id: "T3", kind: "tag", name: "Receipts", color: null },
  { id: "C1", kind: "collection", name: "Q4 Launch", color: null },
];
const mockMembers = new Map<string, Set<string>>([
  ["T1", new Set(["R0", "R1"])],
  ["T2", new Set(["R0", "R2"])],
  ["T3", new Set(["R3"])],
  ["C1", new Set(["R2", "R5"])],
]);
const mockStars = new Map<string, number>([["R2", now - hour]]);
if (archiveScene) {
  mockGroups.push({ id: "C2", kind: "collection", name: "Bug reports", color: null }, { id: "C3", kind: "collection", name: "Onboarding videos", color: null });
  ["A0", "A1", "A7", "A9"].forEach((id) => mockMembers.get("C1")!.add(id));
  mockMembers.set("C2", new Set(["A2", "A5", "A8"]));
  mockMembers.set("C3", new Set(["A4", "A10", "A12"]));
  ["A0", "A3", "A9"].forEach((id) => mockMembers.get("T2")!.add(id));
  ["A2", "A5"].forEach((id) => mockMembers.get("T1")!.add(id));
  mockStars.set("A0", now - hour);
  mockStars.set("A5", now - hour);
}
const mockNotes = new Map<string, string>([["R0", "Crash on save after the 0.21 update. Steps in the ticket."]]);
/** Text "found in images" for the mock search. */
const mockImageText: Record<string, string> = { R0: "Error 0x80070005\nAccess is denied", R2: "Çalışma takvimi 2026" };
let mockGalleries: Array<Record<string, unknown>> = [];
let mockIndexEnabled = true;

const fold = (text: string) =>
  text.normalize("NFKD").replace(/\p{Mn}/gu, "").replace(/ı/g, "i").toLowerCase().normalize("NFC").replace(/\s+/g, " ").trim();

function withLibrary(record: UploadRecord): UploadRecord {
  const ids = (kind: "tag" | "collection") =>
    mockGroups.filter((group) => group.kind === kind && mockMembers.get(group.id)?.has(record.id)).map((group) => group.id);
  return { ...record, starredAt: mockStars.get(record.id) ?? null, note: mockNotes.get(record.id) ?? null, tagIds: ids("tag"), collectionIds: ids("collection") };
}

function mockGroupView(group: MockGroup) {
  return { ...group, foldedName: fold(group.name), createdAt: 0, updatedAt: 0, count: mockMembers.get(group.id)?.size ?? 0 };
}

function libraryChanged() {
  window.setTimeout(() => {
    emit("library-changed");
    emit("history-changed");
  }, 0);
}

/** A rough stand-in for library::search: words over names, notes, tags and
 * the image text above; tag:, is:starred and has:note. */
function mockSearch(query: string) {
  const words = query.match(/-?\w+:"[^"]*"|-?"[^"]*"|\S+/g) ?? [];
  const textOnly: string[] = [];
  const snippets: Record<string, { text: string; start: number; end: number }> = {};
  let unknownTag: string | null = null;
  const ids = history.map(withLibrary).filter((record) =>
    words.every((raw) => {
      const negated = raw.startsWith("-");
      const term = (negated ? raw.slice(1) : raw).replace(/"/g, "");
      let found: boolean;
      if (term.startsWith("tag:")) {
        const tag = mockGroups.find((group) => group.kind === "tag" && fold(group.name) === fold(term.slice(4)));
        if (!tag && !negated) unknownTag = term.slice(4);
        found = !!tag && (record.tagIds ?? []).includes(tag.id);
      } else if (term === "is:starred") {
        found = !!record.starredAt;
      } else if (term === "has:note") {
        found = !!record.note;
      } else {
        const word = fold(term);
        const tagNames = mockGroups.filter((group) => mockMembers.get(group.id)?.has(record.id)).map((group) => fold(group.name));
        const fields = [record.localFilename, record.objectKey, record.note ?? "", ...tagNames].map(fold).join("\u0001");
        const text = mockImageText[record.id];
        const inText = !!text && fold(text).includes(word);
        found = fields.includes(word) || inText;
        if (!fields.includes(word) && inText && !negated) {
          textOnly.push(record.id);
          const line = text.split("\n").find((candidate) => fold(candidate).includes(word)) ?? "";
          const start = fold(line).indexOf(word);
          snippets[record.id] = { text: line, start, end: start + word.length };
        }
      }
      return found !== negated;
    }),
  );
  return { ids: unknownTag ? [] : ids.map((record) => record.id), textOnly, unknownTag, unknownCollection: null, snippets };
}

function mockReport(ids: string[]) {
  return { operationId: "op", done: ids.slice(1), failed: ids.slice(0, 1).map((id) => ({ id, name: history.find((record) => record.id === id)?.localFilename ?? id, reason: "Access Denied" })), notStarted: [], undo: null, output: null };
}

/** Files dropped with Alt held (?alt in the URL), waiting for a name;
 * ?rename starts with one, to see the dialog. */
let pendingNames: NameRequest[] = new URLSearchParams(window.location.search).has("rename")
  ? [{ id: "N1", name: "Screenshot 2026-10-01 at 09.12", extension: "png" }]
  : [];

/** A stand-in QR code: the three finder squares and a scatter of modules
 * from the text, enough to see the layout (it doesn't scan). */
function mockQr(text: string): QrMatrix {
  const size = 33;
  let seed = [...text].reduce((hash, char) => (hash * 31 + char.charCodeAt(0)) >>> 0, 7);
  const finder = (row: number, column: number) => {
    for (const [top, left] of [[0, 0], [0, size - 7], [size - 7, 0]]) {
      const [r, c] = [row - top, column - left];
      if (r >= 0 && r < 7 && c >= 0 && c < 7) return r === 0 || r === 6 || c === 0 || c === 6 || (r >= 2 && r <= 4 && c >= 2 && c <= 4) ? 1 : 0;
      if (r >= -1 && r <= 7 && c >= -1 && c <= 7) return 0;
    }
    return null;
  };
  let modules = "";
  for (let row = 0; row < size; row++) {
    for (let column = 0; column < size; column++) {
      seed = (seed * 1103515245 + 12345) >>> 0;
      modules += String(finder(row, column) ?? (seed >>> 16) % 2);
    }
  }
  return { size, modules };
}

/** "Share to Another Device" and "Import from Another Device": a link from
 * the shared test vectors, whose code is K7P2-QX9M-4TRW. ?dup makes the
 * imported destination one that's already here, uploading to the same
 * place; ?dup=moved makes it upload to another bucket, which "Update
 * Existing" warns about. ?testfail makes the connection test after the
 * import fail. */
const mockTransferLink =
  "aktar://import#AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqtb3kuNh7HmTZAAsoxnF4uSJvWbwAcgdjc8HykCY2sexEkIGCNmWERsoA2f-1YQqaZAM-KR1X_z2vLMQxulRNBFXgNXHOZ76srLl3KfOH8DqV0aBtQyW5nvSf1IdulSa9cqDNfjMUPAycY-CKM_l2Kvs_FeyQXUAR9PGWEsgdNp4BwpIZVOUhr41EdisZOp9Jw5lwR1dHg4ADawbqib1DHbyu0n3uDcoHJrRkbBIZfGppFzOiRT7ZLEWUyI1OFgEzkNpnoNtESI2Z9nFS3jk1cMcEx0YUxqHJo1EwgAWVdoLeZi9gK76SsoT-CpvpZqR56eTh9pNp_dDlOg_4lYUSLVrikhpa6O3GJsGSoSdkg6g9f2Em00M2ADtYjB5y3stTrUTr4a1vbn__r09ean6d4l2d9olT2WQbjB0vS4TFKM_hO9Cuf3kb_GvGVk2tivHSupPTjVjFzcZaP2NaQOnwfbdxLPnkOq7XBsVpun04vHtvTX4h2nQ1a8KNyCI6tlJZO-a8vJkKJrdl0n-kkiCVrxD2SkP5zmzO38eOaCfgfJWgvsGGcyIntXUEy8A09FoOZ441goeDiIHrruFOXHOyNclHP2dLtVPlMGzKCIDra0JXr1";

function mockTransferPayload() {
  const duplicate = new URLSearchParams(window.location.search).get("dup");
  if (duplicate !== null) {
    const existing = destinations.find((destination) => destination.id === "D1")!;
    return {
      destination: {
        ...existing,
        // Written differently on purpose: the same place, so no warning.
        endpoint: `${existing.endpoint.replace(/^https:\/\//, "").toUpperCase()}/`,
        bucket: duplicate === "moved" ? "someone-elses-bucket" : ` ${existing.bucket}`,
        isDefault: false,
      },
      credentials: { accessKeyId: "EXAMPLEACCESSKEYID000", secretAccessKey: "example-secret-not-real-0000000000000000" },
      customTemplate: null,
    };
  }
  return {
    destination: {
      id: "0E984725-C51C-4BF4-9960-E1C80E27ABA0",
      name: "MinIO",
      preset: "minIO",
      endpoint: "http://192.168.1.10:9000",
      region: "us-east-1",
      bucket: "uploads",
      publicBaseURL: "http://192.168.1.10:9000/uploads",
      objectPathTemplate: "{uuid}.{ext}",
      forcePathStyle: true,
      isDefault: false,
      // Shown in the import review, off until kept.
      hooks: [{ id: "H1", kind: "webhook", target: "https://hooks.example.com/aktar", enabled: true }],
      useFor: { kinds: ["image"], extensions: ["dmg"] },
    },
    credentials: { accessKeyId: "minioadmin", secretAccessKey: "minioadmin" },
    customTemplate: null,
  };
}

let mockNote: SharedNote | null = null;

export function installMockBackend(route: string) {
  const language =
    new URLSearchParams(window.location.search).get("lang") ?? import.meta.env.VITE_MOCK_LANG ?? "en";
  mockWindows(route || "panel");
  mockConvertFileSrc("windows");
  mockIPC(
    (cmd, payload) => {
      const args = (payload ?? {}) as Record<string, unknown>;
      switch (cmd) {
        case "app_info":
          return {
            version: "0.1.0",
            language,
            regionLocale: null,
            // ?wayland shows Settings' Wayland shortcut commands.
            wayland: new URLSearchParams(location.search).has("wayland"),
            launchCommand: "aktar",
            packaged: storeScene,
            languageOverride: null,
            languages: [
              ["en", "English"], ["tr", "Türkçe"], ["de", "Deutsch"], ["fr", "Français"],
              ["es", "Español"], ["pt-BR", "Português (Brasil)"], ["ja", "日本語"], ["zh-Hans", "简体中文"],
              ["zh-Hant", "繁體中文"], ["ko", "한국어"], ["it", "Italiano"], ["nl", "Nederlands"], ["pl", "Polski"], ["ru", "Русский"], ["uk", "Українська"], ["id", "Bahasa Indonesia"], ["vi", "Tiếng Việt"],
            ],
          };
        // A new array, as from Rust, so a change shows up in React state.
        case "list_destinations":
          return [...destinations];
        case "set_kind_destination": {
          const { kind, id } = args as { kind: import("../lib/api").FileKind; id: string | null };
          for (const destination of destinations) {
            const kinds = (destination.useFor?.kinds ?? []).filter((existing) => existing !== kind);
            if (destination.id === id) kinds.push(kind);
            destination.useFor = kinds.length > 0 || destination.useFor?.extensions?.length ? { kinds, extensions: destination.useFor?.extensions ?? [] } : null;
          }
          emit("destinations-changed");
          return null;
        }
        case "storage_presets":
          return ([
            "cloudflareR2", "amazonS3", "minIO", "backblazeB2", "digitalOceanSpaces", "customS3", "webdav", "nextcloud", "sftp",
            "ftp", "ftps", "scp", "github", "immich", "pcloud", "localFolder", "customHTTP",
          ] as const).map((preset) => ({ preset, kind: kindOfPreset(preset), capabilities: presetCapabilities(preset) }));
        case "pcloud_configured":
          return false;
        case "pcloud_sign_in":
          throw "Not configured in this build";
        case "bucket_link":
          return `https://example.com/s/${encodeURIComponent(String(args.key ?? ""))}`;
        case "local_folder_problem":
          return null;
        case "choose_local_folder":
          return "C:\\inetpub\\files";
        case "custom_uploader_problem":
          return null;
        case "custom_uploader_has_picgo":
          return false;
        case "custom_uploader_pick_file":
        case "custom_uploader_scan_picgo":
          return null;
        case "list_jobs":
          return jobs;
        case "sync_status":
          return {
            enabled: false,
            destinationId: null,
            destinationName: null,
            state: "off",
            lastSyncAt: null,
            error: null,
            retryAt: null,
            pause: null,
            merging: null,
            notices: { newer: false, damaged: [], clockDevice: null, clockHours: null, cloned: false },
            deviceId: null,
          };
        case "sync_devices":
          return [];
        case "sync_destinations":
          return destinations.map((destination) => ({ id: destination.id, name: destination.name, eligible: true, reason: null }));
        case "sync_suggest_passphrase":
          return "7KQ2-M9XD-4TRB-WHN3-0JCE";
        case "sync_passphrase_length":
          return String((args as { passphrase?: string })?.passphrase ?? "").trim().length;
        case "sync_holds":
          return false;
        case "library_overview":
          return {
            tags: mockGroups.filter((group) => group.kind === "tag").map(mockGroupView),
            collections: mockGroups.filter((group) => group.kind === "collection").map(mockGroupView),
            galleries: mockGalleries,
            starred: mockStars.size,
          };
        case "library_create_group": {
          const name = String(args.name).trim();
          if (!name) throw "Enter a name.";
          if (mockGroups.some((group) => group.kind === args.kind && fold(group.name) === fold(name))) throw { message: `“${name}” already exists.` };
          const group: MockGroup = { id: `G${Date.now()}`, kind: args.kind as "tag" | "collection", name, color: (args.color as string) ?? null };
          mockGroups.push(group);
          mockMembers.set(group.id, new Set((args.uploadIds as string[]) ?? []));
          libraryChanged();
          return mockGroupView(group);
        }
        case "library_rename_group": {
          const group = mockGroups.find((candidate) => candidate.id === args.id);
          const other = mockGroups.find((candidate) => candidate.kind === group?.kind && candidate.id !== args.id && fold(candidate.name) === fold(String(args.name)));
          if (other && !args.merge) throw { message: "Taken", existingId: other.id, existingName: other.name };
          if (group && other) {
            mockMembers.get(group.id)?.forEach((id) => mockMembers.get(other.id)?.add(id));
            mockGroups = mockGroups.filter((candidate) => candidate.id !== group.id);
          } else if (group) group.name = String(args.name).trim();
          libraryChanged();
          return group ? mockGroupView(other ?? group) : null;
        }
        case "library_set_tag_color": {
          const group = mockGroups.find((candidate) => candidate.id === args.id);
          if (group) group.color = (args.color as string) ?? null;
          libraryChanged();
          return null;
        }
        case "library_delete_group":
          mockGroups = mockGroups.filter((group) => group.id !== args.id);
          libraryChanged();
          return null;
        case "library_add_members": {
          const members = mockMembers.get(String(args.groupId)) ?? new Set<string>();
          const added = (args.uploadIds as string[]).filter((id) => !members.has(id));
          added.forEach((id) => members.add(id));
          mockMembers.set(String(args.groupId), members);
          libraryChanged();
          return { added, skipped: [] };
        }
        case "library_add_tags": {
          const added: [string, string[]][] = [];
          for (const name of args.names as string[]) {
            let tag = mockGroups.find((group) => group.kind === "tag" && fold(group.name) === fold(name));
            if (!tag) {
              tag = { id: `G${Date.now()}${name}`, kind: "tag", name, color: null };
              mockGroups.push(tag);
            }
            const members = mockMembers.get(tag.id) ?? new Set<string>();
            const fresh = (args.uploadIds as string[]).filter((id) => !members.has(id));
            fresh.forEach((id) => members.add(id));
            mockMembers.set(tag.id, members);
            added.push([tag.id, fresh]);
          }
          libraryChanged();
          return { added, skipped: [] };
        }
        case "library_remove_members": {
          const members = mockMembers.get(String(args.groupId));
          const removed = (args.uploadIds as string[]).filter((id) => members?.delete(id));
          libraryChanged();
          return removed;
        }
        case "library_set_starred": {
          const before = (args.ids as string[]).map((id) => [id, mockStars.get(id) ?? null]);
          for (const id of args.ids as string[]) {
            if (args.starred) mockStars.set(id, Date.now());
            else mockStars.delete(id);
          }
          libraryChanged();
          return before;
        }
        case "library_restore_stars":
          for (const [id, starredAt] of args.previous as [string, number | null][]) {
            if (starredAt) mockStars.set(id, starredAt);
            else mockStars.delete(id);
          }
          libraryChanged();
          return null;
        case "library_set_note":
          if (String(args.note).trim()) mockNotes.set(String(args.id), String(args.note));
          else mockNotes.delete(String(args.id));
          libraryChanged();
          return null;
        case "library_search":
          return mockSearch(String(args.query));
        case "bulk_split":
          return { eligible: args.ids, ineligible: [], reasons: [], appMode: args.action === "deleteAfter" ? 1 : 0, linksChange: 0, bytes: 1_000_000 };
        case "bucket_move_split":
          return { eligible: args.keys, ineligible: [], reasons: [], appMode: 0, linksChange: (args.keys as string[]).length, bytes: 0 };
        case "bulk_temporary_links":
        case "bulk_move":
        case "bulk_delete_after":
        case "bulk_delete":
        case "bulk_undo":
          return mockReport(args.ids as string[]);
        case "bulk_zip":
          return { ...mockReport((args.items as { id?: string; key?: string }[]).map((item) => item.id ?? item.key ?? "")), output: "C:\\Users\\you\\Downloads\\Aktar.zip" };
        case "bulk_cancel":
          return null;
        case "library_copy_to":
          return { queued: (args.ids as string[]).length, failed: [] };
        case "bulk_gallery_hosts":
          return [["D1", "Screenshots", (args.ids as string[]).length]];
        case "bulk_share_gallery":
        case "bucket_share_gallery": {
          const gallery = {
            id: `GL${Date.now()}`,
            destinationId: "D1",
            pageKey: "galleries/abc.gallery.html",
            memberIds: (args.ids as string[]) ?? [],
            title: "gallery",
            createdAt: Date.now(),
            updatedAt: Date.now(),
            expiresAt: null,
            closed: false,
            destinationName: "Screenshots",
            url: "https://img.example.com/galleries/abc.gallery.html",
          };
          mockGalleries = [gallery, ...mockGalleries];
          libraryChanged();
          return { gallery, link: gallery.url, copied: gallery.url, leftOut: [] };
        }
        case "gallery_set_closed":
        case "gallery_delete":
          mockGalleries = cmd === "gallery_delete" ? mockGalleries.filter((gallery) => gallery.id !== args.id) : mockGalleries;
          libraryChanged();
          return null;
        case "gallery_link":
          return "https://img.example.com/galleries/abc.gallery.html";
        case "gallery_edit_load": {
          const gallery = mockGalleries[0];
          return { destinationId: gallery?.destinationId ?? "", memberIds: gallery?.memberIds ?? [], candidateIds: [] };
        }
        case "share_note": {
          const note = args.note as { filename: string; recordId: string | null };
          mockNote = { recordId: note.recordId ?? "note-1", filename: note.filename, link: `https://img.example.com/2026/12/${encodeURIComponent(note.filename)}.html` };
          return mockNote;
        }
        case "shared_note":
          return mockNote;
        case "share_once":
          return { link: "https://img.example.com/e/AbCdEfGhIjKlMnOpQrStUv.html#k=mock", expiresAt: new Date(Date.now() + 86_400_000).toISOString() };
        case "clipboard_text":
          return "Wi-Fi password: correct horse battery staple";
        case "has_virus_total_key":
        case "take_share_once_request":
          return false;
        case "bucket_move_many":
          return mockReport(args.keys as string[]);
        case "bucket_temporary_links":
          return (args.keys as string[]).map((key) => `https://files.example.com/${key}?X-Amz-Signature=mock`).join("\n");
        case "library_statistics":
          return {
            range: args.range,
            uploads: history.length,
            uploadedBytes: history.reduce((sum, record) => sum + record.byteSize, 0),
            storedCount: history.length,
            storedBytes: history.reduce((sum, record) => sum + record.byteSize, 0),
            destinations: [
              { destinationId: "D1", name: "Screenshots", exists: true, uploads: 4, uploadedBytes: 3_200_000, storedCount: 4, storedBytes: 3_200_000, counted: null, canCount: true, cost: { currency: "USD", monthly: 0, yours: false, accountSize: 1, egress: "Egress free.", minimumDays: null, note: null, source: "https://developers.cloudflare.com/r2/pricing/" } },
              { destinationId: "D2", name: "Backups", exists: true, uploads: 2, uploadedBytes: 48_233_377, storedCount: 2, storedBytes: 48_233_377, counted: null, canCount: true, cost: null },
              { destinationId: "OLD", name: "Old bucket", exists: false, uploads: 3, uploadedBytes: 900_000, storedCount: 0, storedBytes: 0, counted: null, canCount: false, cost: null },
            ],
            months: Array.from({ length: 12 }, (_, index) => ({ month: `2026-${String(index + 1).padStart(2, "0")}`, uploads: (index * 7) % 13, bytes: index * 1_000_000 })),
            kinds: [
              { key: "image", count: 3, bytes: 3_208_668 },
              { key: "pdf", count: 1, bytes: 13_264 },
              { key: "archive", count: 1, bytes: 48_220_113 },
              { key: "text", count: 1, bytes: 5_210 },
            ],
            sources: [
              { key: "hand", count: 5, bytes: 50_000_000 },
              { key: "watched", count: 1, bytes: 482_113 },
            ],
            largest: [...history].sort((a, b) => b.byteSize - a.byteSize).slice(0, 10).map((record) => ({ id: record.id, filename: record.localFilename, destinationName: record.destinationName, bytes: record.byteSize })),
            totals: [{ currency: "USD", monthly: 0 }],
            pricesAsOf: "2026-12-06",
          };
        case "stats_count_bucket":
          return { objects: 1234, bytes: 9_876_543_210, aktarObjects: 210, aktarBytes: 12_345_678, countedAt: Date.now(), truncated: false };
        case "stats_set_price":
          return null;
        case "text_index_status":
          return { enabled: mockIndexEnabled, indexed: 42, pending: 3, unavailable: null, pausedForPower: false };
        case "text_index_older_uploads":
          return { count: 12, bytes: 34_000_000 };
        case "text_index_index_older":
        case "text_index_rebuild":
          return 12;
        case "text_index_clear":
          return null;
        case "link_health_overview":
          return {
            entries: archiveScene ? { A3: { state: "not-found", broken: true, label: "Not found (404)", checkedAt: now } } : {},
            running: false,
            done: 0,
            total: 0,
            lastRun: null,
          };
        case "list_history":
          return history.map(withLibrary);
        case "recent_uploads":
          return history.slice(0, args.limit as number).map(withLibrary);
        case "load_record_thumbnail":
          return false;
        case "bucket_thumbnail":
          return null;
        case "thumbnail_usage":
          return 4_812_800;
        case "capture_tools":
          return mockCaptureTools();
        case "captures_recent":
        case "capture_ids":
          return [];
        case "steps_state":
          return { active: false, steps: [], destinationName: null, makesPage: true, copyMarkdown: false };
        case "transcripts_state":
          return {
            available: true,
            enabled: false,
            language: null,
            modelReady: false,
            downloading: null,
            downloadError: null,
            jobs: {},
            ffmpeg: false,
            languages: [["en", "English"], ["tr", "Türkçe"]],
          };
        case "clear_thumbnails":
          return null;
        case "thumbnail_cleanup_prefix":
          return null;
        case "has_cloudflare_token":
          return false;
        case "watermark_logo":
        case "pick_watermark_logo":
          return null;
        case "check_cloudflare_token":
          return (args.token as string | null) ? null : Promise.reject("Invalid API Token");
        case "test_destination_hook":
        case "replace_upload":
        case "replace_object":
          return null;
        case "set_destination_shortcut": {
          const shortcuts = { ...(settings.destinationShortcuts ?? {}) };
          if (args.accelerator) shortcuts[args.id as string] = args.accelerator as string;
          else delete shortcuts[args.id as string];
          settings = { ...settings, destinationShortcuts: shortcuts };
          return null;
        }
        // Like Rust's routing::hints: what other destinations claim.
        case "routing_hints":
          return destinations
            .filter((destination) => !destination.isDefault && destination.useFor)
            .map((destination) => {
              const labels: Record<string, string> = { image: "Images", video: "Videos", audio: "Audio", document: "Documents", archive: "Archives" };
              const parts = [
                ...(destination.useFor?.kinds ?? []).map((kind) => labels[kind]),
                ...(destination.useFor?.extensions ?? []).map((extension) => `.${extension}`),
              ];
              return `${parts.join(", ")} go to ${destination.name}.`;
            });
        case "short_link_providers":
          return { providers: shortLinkProviders.providers, customTemplate: null };
        case "saved_short_link_provider":
          return null;
        case "short_link_info":
          return { links: [], activeId: null, canCreate: false, hasStats: false };
        case "short_link_move_plan":
          return "nothing";
        case "bucket_move":
          return { key: args.to, keptOriginal: false };
        case "remove_from_history":
          history = history.filter((record) => !(args.ids as string[]).includes(record.id));
          return null;
        case "delete_remote":
          return {};
        case "trash_list":
          return [
            {
              destinationId: destinations[0]?.id ?? "",
              destinationName: destinations[0]?.name ?? "",
              items: [
                {
                  trashKey: ".aktar-trash/2026-12-01/2026/12/x7Kp2.png",
                  originalKey: "2026/12/x7Kp2.png",
                  name: "x7Kp2.png",
                  folder: "2026/12",
                  deletedOn: "2026-12-01",
                  size: 184_320,
                  daysLeft: 27,
                  companions: [],
                },
              ],
              allKeys: [".aktar-trash/2026-12-01/2026/12/x7Kp2.png"],
              error: null,
            },
          ];
        case "trash_restore_target":
          return { key: "2026/12/x7Kp2-2.png", name: "x7Kp2-2.png", renamed: true };
        case "trash_restore":
        case "trash_delete":
          return null;
        case "get_settings":
          return settings;
        case "update_settings": {
          const { captureFolder, ...patch } = args.patch as Partial<Settings>;
          settings = { ...settings, ...patch };
          if (captureFolder !== undefined) settings = { ...settings, captureFolder: captureFolder || undefined };
          return settings;
        }
        case "get_launch_at_login":
          return true;
        case "local_api_state":
          return localApi;
        case "api_access_log":
          return [
            { at: new Date().toISOString(), tokenId: "4f1c2a9be0d34a51", client: "Default", method: "GET", path: "/v1/uploads", status: 200, bytes: 0 },
            { at: new Date().toISOString(), tokenId: null, client: null, method: "POST", path: "/v1/uploads", status: 401, bytes: 0 },
          ];
        case "update_status":
          return update;
        case "list_objects":
          return listing(args.prefix as string, args.recursive as boolean);
        case "bucket_presign":
        case "record_temporary_link":
        case "record_preview_link":
          return photo(1025);
        case "set_destination_link": {
          const destination = destinations.find((d) => d.id === args.id);
          if (destination) destination.temporaryLink = (args.seconds as number | null) ?? null;
          if (destination?.edge) destination.edge = { ...destination.edge, linkDays: null };
          return null;
        }
        case "set_destination_expiry": {
          const destination = destinations.find((d) => d.id === args.id);
          if (destination) destination.expiryDays = args.days as number;
          return null;
        }
        case "fetch_remote":
          return fetch(args.url as string).then((response) => response.arrayBuffer());
        case "expiry_rules_status":
          return settings.expiryRules?.[args.destinationId as string] ?? null;
        case "set_up_expiry_rules":
          return {
            status: { kind: "denied", message: "Access Denied" },
            checkedAt: Date.now(),
          };
        case "expiry_prefixes_in_use":
          return [];
        case "remove_expiry_rules":
          return null;
        // ?testfail: the bucket can't be reached at all.
        case "test_connection":
          return new Promise((resolve, reject) =>
            window.setTimeout(
              () =>
                new URLSearchParams(window.location.search).has("testfail")
                  ? reject("error sending request for url (http://192.168.1.10:9000/uploads)")
                  : resolve({ bucketReachable: true, writable: true, publicLink: { kind: "status", code: 403 } }),
              700,
            ),
          );
        case "upload_clipboard":
          return false;
        case "capture_screen":
          return null;
        // The newest upload can be undone, as right after it's done.
        case "undoable_uploads":
          return storeScene ? [] : history.slice(0, 1).map((record) => record.id);
        case "undo_upload":
          history = history.filter((record) => record.id !== args.id);
          return null;
        case "set_action_shortcut": {
          const keys: Record<string, keyof Settings> = {
            upload: "shortcut",
            uploadAndPaste: "pasteShortcut",
            rename: "renameShortcut",
            capture: "captureShortcut",
            captureAndPaste: "capturePasteShortcut",
            undo: "undoShortcut",
          };
          settings = { ...settings, [keys[args.action as string]]: (args.accelerator as string | null) ?? null };
          return null;
        }
        case "upload_files":
          if (args.rename || new URLSearchParams(window.location.search).has("alt")) {
            for (const path of args.paths as string[]) {
              const filename = path.split(/[\\/]/).pop() ?? path;
              const dot = filename.lastIndexOf(".");
              pendingNames.push({
                id: `N${Date.now()}${pendingNames.length}`,
                name: dot > 0 ? filename.slice(0, dot) : filename,
                extension: dot > 0 ? filename.slice(dot + 1) : "",
              });
            }
          }
          return (args.paths as string[]).length;
        case "bucket_upload":
          return (args.paths as string[]).length;
        case "pending_names":
          return pendingNames;
        case "pending_passwords":
          return [];
        case "resolve_password":
          return null;
        case "list_requests":
          return mockRequests;
        case "create_request": {
          const request = args.request as {
            title: string;
            note: string;
            seconds: number;
            slotCount: number;
            maxBytes: number;
            destinationId: string | null;
            accept: string;
            webhook: string;
          };
          const accept = request.accept
            .split(/[\s,;]+/)
            .filter(Boolean)
            .map((part) => part.replace(/^\./, "").toLowerCase());
          const now = Date.now();
          const made = {
            id: `R${now}`,
            destinationID: request.destinationId ?? "",
            title: request.title,
            note: request.note,
            createdAt: new Date(now).toISOString(),
            expiresAt: new Date(now + request.seconds * 1000).toISOString(),
            slotCount: request.slotCount,
            maxBytes: request.maxBytes,
            link: `https://img.example.com/.aktar/requests/R${now}/index.html`,
            received: 0,
            closedAt: null,
            accept: accept.length ? [...new Set(accept)] : null,
            webhook: request.webhook.trim() || null,
          };
          mockRequests = [made, ...mockRequests];
          return made;
        }
        case "check_requests":
          return null;
        case "close_request":
          mockRequests = mockRequests.map((request) => (request.id === args.id ? { ...request, closedAt: new Date().toISOString() } : request));
          return null;
        case "extend_request": {
          const expiresAt = new Date(Date.now() + (args.seconds as number) * 1000).toISOString();
          mockRequests = mockRequests.map((request) => (request.id === args.id ? { ...request, expiresAt } : request));
          return { request: mockRequests.find((request) => request.id === args.id), linkChanged: false };
        }
        case "clone_request": {
          const request = mockRequests.find((candidate) => candidate.id === args.id) as
            | { destinationID: string; title: string; note: string; createdAt: string; expiresAt: string; slotCount: number; maxBytes: number; accept?: string[] | null; webhook?: string | null }
            | undefined;
          if (!request) return null;
          const length = (Date.parse(request.expiresAt) - Date.parse(request.createdAt)) / 1000;
          const seconds = [3600, 86_400, 604_800].reduce((best, value) => (Math.abs(value - length) < Math.abs(best - length) ? value : best));
          return {
            destinationId: request.destinationID,
            title: request.title,
            note: request.note,
            seconds,
            slotCount: request.slotCount,
            maxBytes: request.maxBytes,
            accept: (request.accept ?? []).join(", "),
            webhook: request.webhook ?? "",
          };
        }
        case "close_page_link":
        case "reopen_page_link":
          return null;
        case "forget_request":
          mockRequests = mockRequests.filter((request) => request.id !== args.id);
          return null;
        case "resolve_name":
          pendingNames = pendingNames.filter((request) => request.id !== args.id);
          return null;
        case "alt_key_down":
          return new URLSearchParams(window.location.search).has("alt");
        case "qr_code":
          return mockQr(args.text as string);
        case "create_transfer":
          return { link: mockTransferLink, code: "K7P2-QX9M-4TRW" };
        // The share dialog keeps its window out of screenshots.
        case "plugin:window|set_content_protected":
          return null;
        case "check_transfer_link": {
          const link = String(args.link).trim();
          return /^aktar:\/\/import#[\w-]{60,}$/i.test(link) || /^[\w-]{60,}$/.test(link) ? null : Promise.reject("notTransfer");
        }
        case "open_transfer":
          return String(args.code).toUpperCase().replace(/[\s-]/g, "") === "K7P2QX9M4TRW"
            ? mockTransferPayload()
            : Promise.reject("wrongCode");
        // Rust trims what it decodes; the mock payload keeps a space to
        // show that it doesn't count as another bucket.
        case "import_destination": {
          const imported = args.config as DestinationConfig;
          const index = destinations.findIndex((destination) => destination.id === imported.id);
          const config = {
            ...imported,
            bucket: imported.bucket.trim(),
            isDefault: index >= 0 ? destinations[index].isDefault : destinations.length === 0,
          };
          if (index >= 0) destinations[index] = config;
          else destinations.push(config);
          window.setTimeout(() => emit("destinations-changed"), 0);
          return config;
        }
        // "Set Up Cloudflare R2": a token with "bad" in it is refused;
        // ?onecf shows a single account.
        case "open_cloudflare_token_page":
        case "edge_open_token_page":
        case "edge_open_workers_dashboard":
          return null;
        // Aktar Edge (docs/aktar-edge.md): a plan, a setup that runs its
        // steps, update, remove and forget.
        case "edge_health": {
          const edge = destinations.find((d) => d.id === args.destinationId)?.edge;
          return {
            version: edge?.version ?? null,
            bundledVersion: "1.0.0",
            state: edge?.version === "1.0.0" ? "upToDate" : "updateAvailable",
            error: null,
            features: ["stats", "events", "notify"],
            hasKey: true,
            sendTo: mockEdgeSendTo,
          };
        }
        case "edge_save_notifications": {
          const url = typeof args.sendToUrl === "string" ? args.sendToUrl.trim() : "";
          if (url && !url.startsWith("https://")) return Promise.reject("The notify URL must start with https://.");
          mockEdgeSendTo = { url: url || null, format: args.sendToFormat === "json" ? "json" : "ntfy" };
          const destination = destinations.find((d) => d.id === args.destinationId);
          if (destination?.edge) destination.edge = { ...destination.edge, notify: args.notify as EdgeNotify };
          emit("destinations-changed");
          return null;
        }
        // Counts for D1's uploads (route mode): made up from the record's
        // place in history, the newest not viewed yet.
        case "edge_stats": {
          const answer: Record<string, EdgeRecordViews> = {};
          for (const id of args.recordIds as string[]) {
            const index = history.findIndex((record) => record.id === id);
            const record = history[index];
            if (!record || !destinations.find((d) => d.id === record.destinationId)?.edge) continue;
            const views = index === 0 ? 0 : (index * 7) % 40;
            answer[id] = {
              views,
              downloads: Math.floor(views / 3),
              firstViewedAt: views ? record.createdAt + hour : null,
              counted: true,
              error: null,
            };
          }
          return new Promise((resolve) => window.setTimeout(() => resolve(answer), 300));
        }
        // Download limits (docs/aktar-edge.md, E2): links on the mock Edge.
        case "edge_take_limited_upload_request":
          return false;
        case "edge_upload_limited": {
          const edge = destinations.find((d) => d.id === args.destinationId)?.edge;
          const uploads = (args.paths as string[]).map((path, index) => {
            const filename = path.split(/[\\/]/).pop() ?? "file";
            return { recordId: `limited-${Date.now()}-${index}`, filename, url: `${edge?.url ?? "https://files.example.com"}/aktar-limited/Q2xd8LmP0aZk3VbN7rT1yW/${encodeURIComponent(filename)}` };
          });
          return new Promise((resolve) => window.setTimeout(() => resolve({ uploads, failed: [] }), 900));
        }
        case "edge_limited_link": {
          const record = history.find((r) => r.id === args.recordId);
          const edge = destinations.find((d) => d.id === record?.destinationId)?.edge;
          const name = record?.objectKey.split("/").pop() ?? "file";
          const url = `${edge?.url ?? "https://files.example.com"}/aktar-limited/b7Hc2Jk9LmN4pQ6rS8tU0v/${encodeURIComponent(name)}`;
          mockEdgeLinks.push({ recordId: String(args.recordId), link: { id: url, kind: "limit", url, max: Number(args.downloads), remaining: Number(args.downloads), expiresAt: null, createdAt: Date.now(), state: "open" } });
          return new Promise((resolve) => window.setTimeout(() => resolve(url), 600));
        }
        case "edge_long_link": {
          const record = history.find((r) => r.id === args.recordId);
          const edge = destinations.find((d) => d.id === record?.destinationId)?.edge;
          const name = record?.objectKey.split("/").pop() ?? "file";
          const url = `${edge?.url ?? "https://files.example.com"}/_aktar/s/mock-payload.mock-sig-${Date.now() % 1000}/${encodeURIComponent(name)}`;
          mockEdgeLinks.push({ recordId: String(args.recordId), link: { id: url, kind: "signed", url, max: null, remaining: null, expiresAt: Number(args.expires) * 1000, createdAt: Date.now(), state: "open" } });
          return url;
        }
        case "set_destination_edge_link": {
          const destination = destinations.find((d) => d.id === args.id);
          if (destination?.edge) {
            destination.edge = { ...destination.edge, linkDays: (args.days as number | null) ?? null };
            if (args.days) destination.temporaryLink = 604_800;
          }
          emit("destinations-changed");
          return null;
        }
        // Comments and reactions (E4): every page starts with two comments.
        case "set_destination_edge_comments": {
          const destination = destinations.find((d) => d.id === args.id);
          if (destination?.edge) destination.edge = { ...destination.edge, comments: args.on ? true : null };
          emit("destinations-changed");
          return null;
        }
        case "edge_page_feedback": {
          const id = String(args.recordId);
          const state = (mockEdgeFeedback[id] ??= {
            on: true,
            comments: [
              { id: 1, name: "Deniz", body: "Looks great, thanks for sharing!", at: now - 5 * hour },
              { id: 2, name: "", body: "Could you send the full size one too?", at: now - hour },
            ],
          });
          return {
            on: state.on,
            reactions: state.on ? [{ emoji: "👍", count: 4 }, { emoji: "🎉", count: 1 }] : [],
            comments: state.on ? state.comments : [],
            turnstile: true,
            edgeLink: null,
          };
        }
        case "edge_set_page_feedback": {
          const state = mockEdgeFeedback[String(args.recordId)];
          if (state) state.on = !!args.on;
          return null;
        }
        case "edge_delete_comment": {
          const state = mockEdgeFeedback[String(args.recordId)];
          if (state) state.comments = state.comments.filter((comment) => comment.id !== args.commentId);
          return null;
        }
        case "edge_record_links":
          return { own: null, links: mockEdgeLinks.filter((entry) => entry.recordId === args.recordId).map((entry) => entry.link), error: null };
        case "edge_close_link": {
          const index = mockEdgeLinks.findIndex((entry) => entry.recordId === args.recordId && entry.link.id === args.linkId);
          if (index >= 0) mockEdgeLinks.splice(index, 1);
          return null;
        }
        case "edge_plan":
          return new Promise((resolve) =>
            window.setTimeout(
              () =>
                resolve({
                  accounts: [{ id: "0123456789abcdef", name: "Example Account" }],
                  accountId: "0123456789abcdef",
                  mode: "workersDev",
                  reason: "notOnCloudflare",
                  host: "files.example.com",
                  zone: null,
                  worker: "aktar-edge-team-backups",
                  sealedKeys: false,
                }),
              500,
            ),
          );
        // Same links, different bucket (docs/aktar-edge.md, O4): a move that
        // lists and copies a few hundred files on the mock buckets.
        case "edge_setup_option": {
          const destination = destinations.find((d) => d.id === args.destinationId);
          if (!destination || kindOfPreset(destination.preset) !== "s3") return null;
          return destination.preset === "cloudflareR2" ? { kind: "r2" } : { kind: "unavailable", reason: "Aktar Edge needs this destination’s public domain on Cloudflare." };
        }
        case "edge_move_targets":
          return destinations
            .filter((d) => d.id !== args.destinationId)
            .map((d) => ({ id: d.id, name: d.name, problem: d.edge ? "This destination has its own Aktar Edge." : kindOfPreset(d.preset) === "s3" ? null : "Pick an S3-compatible destination." }));
        case "edge_move_state":
          return mockMove;
        case "edge_move_cancel":
          mockMoveCancelled = true;
          return null;
        case "edge_move_stop_reading":
          mockMove = null;
          return emit("edge-move-changed").then(() => null);
        case "edge_move_start":
          return (async () => {
            mockMoveCancelled = false;
            mockMove = { sourceId: args.sourceId as string, targetId: args.targetId as string, phase: "copying", startedAt: Math.floor(Date.now() / 1000), running: true };
            await emit("edge-move-changed");
            const total = 240;
            for (let listed = 0; listed <= total; listed += 80) {
              await emit("edge-move-progress", { total: listed, copied: 0, failed: 0, listing: true });
              await new Promise((resolve) => window.setTimeout(resolve, 250));
            }
            let copied = 0;
            while (copied < total && !mockMoveCancelled) {
              copied = Math.min(total, copied + 12);
              await emit("edge-move-progress", { total, copied, failed: 0, listing: false });
              await new Promise((resolve) => window.setTimeout(resolve, 120));
            }
            const finished = copied === total;
            const source = destinations.find((d) => d.id === args.sourceId);
            const target = destinations.find((d) => d.id === args.targetId);
            if (finished && source && target) {
              target.edge = source.edge;
              target.publicBaseURL = source.publicBaseURL;
              source.edge = null;
            }
            mockMove = { ...mockMove!, phase: finished ? "finished" : "copying", running: false };
            await emit("destinations-changed");
            await emit("edge-move-changed");
            return { total, copied, failed: 0, listing: false, cancelled: !finished, failures: [], finished };
          })();
        // Import from Another Service (docs/aktar-edge.md, N4): a few dozen
        // files from a mock Zipline, with a short link.
        case "edge_add_host":
          return (async () => {
            await emit("edge-progress", { stage: "reach", state: "running" });
            await new Promise((resolve) => window.setTimeout(resolve, 500));
            await emit("edge-progress", { stage: "reach", state: "done" });
            return null;
          })();
        case "service_import_unfinished":
          return false;
        case "service_import_cancel":
          mockImportCancelled = true;
          return null;
        case "service_import_export_map":
          return true;
        case "service_import_start":
          return (async () => {
            mockImportCancelled = false;
            const request = args.request as { service: string; address: string; targetId: string };
            const total = 36;
            await emit("service-import-progress", { kind: "listing", soFar: total });
            let imported = 0;
            while (imported < total && !mockImportCancelled) {
              imported += 1;
              await emit("service-import-progress", { kind: "importing", imported, failed: 0, total });
              await new Promise((resolve) => window.setTimeout(resolve, 80));
            }
            const target = destinations.find((d) => d.id === request.targetId);
            if (target?.edge && !mockImportCancelled) {
              await emit("service-import-progress", { kind: "edge" });
              await new Promise((resolve) => window.setTimeout(resolve, 400));
            }
            let host = "zip.example.com";
            try {
              host = new URL(/:\/\//.test(request.address) ? request.address : `https://${request.address}`).hostname;
            } catch {
              // The mock's own host.
            }
            return {
              imported,
              failed: 0,
              total,
              alreadyImported: 0,
              cancelled: mockImportCancelled,
              failures: [],
              shortLinks: request.service === "zipline" ? 1 : 0,
              skippedShortLinks: 0,
              redirects: imported * 2,
              hosts: [host],
              edge: target?.edge ? { kind: "sent", route: target.edge.mode === "route" } : { kind: "none" },
            };
          })();
        case "edge_install":
        case "edge_update":
        case "edge_remove": {
          const stages =
            cmd === "edge_install"
              ? ["database", "worker", "reach", "turnstile", "check", "save"]
              : cmd === "edge_update"
                ? ["worker", "check"]
                : ["reach", "worker", "turnstile", "database"];
          return (async () => {
            for (const stage of stages) {
              await emit("edge-progress", { stage, state: "running" });
              await new Promise((resolve) => window.setTimeout(resolve, 400));
              await emit("edge-progress", { stage, state: stage === "turnstile" && cmd !== "edge_remove" ? "skipped" : "done" });
            }
            const destination = destinations.find((d) => d.id === args.destinationId);
            if (destination && cmd === "edge_remove") destination.edge = null;
            if (destination && cmd !== "edge_remove") {
              destination.edge = {
                url: destination.edge?.url ?? "https://aktar-edge-team-backups.example.workers.dev",
                mode: destination.edge?.mode ?? "workersDev",
                accountId: "0123456789abcdef",
                worker: "aktar-edge-team-backups",
                databaseId: "11111111-2222-3333-4444-555555555555",
                version: "1.0.0",
              };
            }
            await emit("destinations-changed");
            if (cmd === "edge_remove") return null;
            return { url: destination?.edge?.url ?? "", version: "1.0.0", mode: destination?.edge?.mode ?? "workersDev", turnstile: false };
          })();
        }
        case "edge_forget": {
          const destination = destinations.find((d) => d.id === args.destinationId);
          if (destination) destination.edge = null;
          emit("destinations-changed");
          return null;
        }
        case "cloudflare_check_token":
          return new Promise((resolve, reject) =>
            window.setTimeout(
              () =>
                String(args.token).includes("bad")
                  ? reject("Invalid API Token")
                  : resolve({
                      tokenId: "0123456789abcdef0123456789abcdef", // gitleaks:allow (sample)
                      accounts: new URLSearchParams(window.location.search).has("onecf")
                        ? [{ id: "a1", name: "Mert's Account" }]
                        : [
                            { id: "a1", name: "Mert's Account" },
                            { id: "a2", name: "Mivo Studio" },
                          ],
                    }),
              500,
            ),
          );
        case "cloudflare_account":
          return new Promise((resolve) =>
            window.setTimeout(
              () =>
                resolve(
                  args.accountId === "a1"
                    ? { buckets: ["aktar", "photos"], zones: [{ id: "z1", name: "example.com" }, { id: "z2", name: "example.org" }] }
                    : { buckets: [], zones: [] },
                ),
              400,
            ),
          );
        case "cloudflare_create_bucket":
        case "cloudflare_enable_public_links":
          return new Promise((resolve) =>
            window.setTimeout(
              () => resolve(args.domain ? `https://${args.domain}` : "https://pub-0123456789abcdef.r2.dev"),
              700,
            ),
          );
        case "cloudflare_save_destination": {
          const config: DestinationConfig = {
            id: `D${Date.now()}`,
            name: String(args.name),
            preset: "cloudflareR2",
            accountID: String(args.accountId),
            endpoint: `https://${args.accountId}.r2.cloudflarestorage.com`,
            region: "auto",
            bucket: String(args.bucket),
            publicBaseURL: String(args.publicBaseUrl),
            objectPathTemplate: args.ownDomain ? "{short}.{ext}" : "{year}/{month}/{short}.{ext}",
            forcePathStyle: false,
            isDefault: destinations.length === 0,
          };
          destinations.push(config);
          window.setTimeout(() => emit("destinations-changed"), 0);
          return config;
        }
        case "set_rename_shortcut":
          settings = { ...settings, renameShortcut: (args.accelerator as string | null) ?? null };
          return null;
        case "set_shortcut":
          settings = { ...settings, shortcut: (args.accelerator as string | null) ?? null };
          return null;
        case "watched_folders":
          return watched;
        case "check_watch_folder":
          return { path: args.path, name: String(args.path).split(/[\\/]/).pop(), existingFiles: 37 };
        case "add_watched_folder":
        case "add_screenshots_folder": {
          const path = (args.path as string | undefined) ?? "C:\\Users\\you\\Pictures\\Screenshots";
          const folder = watchedBase(`W${Date.now()}`, path.split(/[\\/]/).pop() ?? path, path);
          setWatched({
            folders: [
              ...watched.folders,
              {
                ...folder,
                status: "watching",
                waiting: 0,
                uploading: 0,
                failed: 0,
                awaitingConfirmation: 0,
                deleting: 0,
                awaitingDeleteConfirmation: 0,
                lastUploadAt: null,
                lastError: null,
              },
            ],
          });
          return folder;
        }
        case "save_watched_folder": {
          const saved = args.folder as WatchedFolder;
          return setWatched({ folders: watched.folders.map((folder) => (folder.id === saved.id ? { ...folder, ...saved } : folder)) });
        }
        case "remove_watched_folder":
          return setWatched({ folders: watched.folders.filter((folder) => folder.id !== args.id) });
        case "set_watched_folder_enabled":
          return setWatched({
            folders: watched.folders.map((folder) =>
              folder.id === args.id ? { ...folder, enabled: args.enabled as boolean, status: args.enabled ? "watching" : "disabled" } : folder,
            ),
          });
        case "confirm_watched_batch":
          return setWatched({ folders: watched.folders.map((folder) => (folder.id === args.id ? { ...folder, awaitingConfirmation: 0 } : folder)) });
        case "confirm_watched_deletions":
          return setWatched({ folders: watched.folders.map((folder) => (folder.id === args.id ? { ...folder, awaitingDeleteConfirmation: 0 } : folder)) });
        case "pause_watching": {
          const until = args.untilTomorrow
            ? new Date(new Date().setHours(24, 0, 0, 0)).toISOString()
            : args.minutes
              ? new Date(Date.now() + (args.minutes as number) * 60_000).toISOString()
              : "forever";
          return setWatched({ paused: true, pauseReason: "user", pausedUntil: until });
        }
        case "resume_watching":
          return setWatched({ paused: false, pauseReason: null, pausedUntil: null });
        case "set_watch_pause_conditions":
          return setWatched({
            pauseOnBattery: (args.onBattery as boolean | null) ?? watched.pauseOnBattery,
            pauseOnMetered: (args.onMetered as boolean | null) ?? watched.pauseOnMetered,
          });
        case "take_library_reveal":
          return null;
        case "take_settings_request":
          return { tab: new URLSearchParams(window.location.search).get("tab"), watchPath: null };
        case "test_watch_hook":
          return null;
        case "dismiss_job":
        case "cancel_job":
          jobs = jobs.filter((job) => job.id !== args.id);
          return null;
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );
}

/** The capture tools a Windows PC might have: ShareX and Flameshot
 * installed, the rest not. */
function mockCaptureTools(): CaptureToolStatus[] {
  const program = "C:\\Program Files\\Aktar\\aktar.exe";
  const send = (placeholder: string) => ({
    uploadProgram: program,
    uploadArguments: `--upload "${placeholder}"`,
    uploadCommand: `"${program}" --upload "${placeholder}"`,
  });
  const none = { uploadProgram: null, uploadArguments: null, uploadCommand: null };
  return [
    { id: "aktar", name: "Aktar", kind: "aktar", canStart: true, installed: true, website: "", defaultFolder: null, ...none },
    { id: "system", name: "", kind: "system", canStart: true, installed: true, website: "", defaultFolder: null, ...none },
    { id: "sharex", name: "ShareX", kind: "send", canStart: true, installed: true, website: "https://getsharex.com/", defaultFolder: null, ...send("$input") },
    { id: "flameshot", name: "Flameshot", kind: "run", canStart: true, installed: true, website: "https://flameshot.org/", defaultFolder: null, ...none },
    { id: "greenshot", name: "Greenshot", kind: "send", canStart: false, installed: false, website: "https://getgreenshot.org/", defaultFolder: null, ...send("{0}") },
    { id: "snagit", name: "Snagit", kind: "send", canStart: false, installed: false, website: "https://www.techsmith.com/snagit/", defaultFolder: null, ...send("%1") },
    { id: "picpick", name: "PicPick", kind: "send", canStart: false, installed: false, website: "https://picpick.app/", defaultFolder: null, ...send("%1") },
  ];
}
