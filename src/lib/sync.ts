// History sync (the Mac repo's docs/history-sync.md): typed wrappers around
// src-tauri/src/sync/commands.rs, the status line's text and a live hook.

import { invoke } from "@tauri-apps/api/core";

import { events } from "./api";
import { useLive } from "./hooks";
import type { Translate } from "./i18n";

export const syncEvents = {
  /** The status changed (`SyncStatus`). */
  syncChanged: "sync-changed",
} as const;

export type SyncPause =
  | { kind: "passphraseChanged"; by: string | null }
  | { kind: "reset" }
  | { kind: "removed"; by: string | null }
  | { kind: "newer" }
  | { kind: "damaged" }
  | { kind: "destinationGone" }
  | { kind: "keyMissing" };

export interface SyncNotices {
  newer: boolean;
  /** Names of devices whose sync data couldn't be read. */
  damaged: string[];
  clockDevice: string | null;
  clockHours: number | null;
  cloned: boolean;
}

export interface SyncStatus {
  enabled: boolean;
  destinationId: string | null;
  destinationName: string | null;
  state: "off" | "ok" | "running" | "offline" | "error" | "paused";
  lastSyncAt: number | null;
  error: string | null;
  retryAt: number | null;
  pause: SyncPause | null;
  /** [uploads, devices] during a first sync. */
  merging: [number, number] | null;
  notices: SyncNotices;
  deviceId: string | null;
}

export interface SyncDestination {
  id: string;
  name: string;
  eligible: boolean;
  /** "Can't list files" / "Can't read files back". */
  reason: string | null;
}

export interface SyncDevice {
  id: string;
  name: string;
  platform: string;
  app: string;
  lastSeen: number | null;
  thisDevice: boolean;
  left: boolean;
}

/** What a QR transfer carries for History Sync: never the passphrase. */
export interface SyncGrant {
  id: string;
  epoch: number;
  key: string;
}

export const MIN_PASSPHRASE = 12;

export const syncApi = {
  status: () => invoke<SyncStatus>("sync_status"),
  destinations: () => invoke<SyncDestination[]>("sync_destinations"),
  suggestPassphrase: () => invoke<string>("sync_suggest_passphrase"),
  passphraseLength: (passphrase: string) => invoke<number>("sync_passphrase_length", { passphrase }),
  /** The probe, then whether there's a group: Start or Join. */
  inspect: (destinationId: string) => invoke<{ exists: boolean }>("sync_inspect", { destinationId }),
  start: (destinationId: string, passphrase: string) => invoke<void>("sync_start", { destinationId, passphrase }),
  join: (destinationId: string, passphrase: string) => invoke<void>("sync_join", { destinationId, passphrase }),
  joinWithGrant: (destinationId: string, grant: SyncGrant) => invoke<void>("sync_join_with_grant", { destinationId, grant }),
  enterPassphrase: (passphrase: string) => invoke<void>("sync_enter_passphrase", { passphrase }),
  syncNow: () => invoke<void>("sync_now"),
  changePassphrase: (current: string, next: string) => invoke<void>("sync_change_passphrase", { current, new: next }),
  removeDevice: (deviceId: string) => invoke<void>("sync_remove_device", { deviceId }),
  turnOff: () => invoke<void>("sync_turn_off"),
  reset: () => invoke<void>("sync_reset"),
  devices: () => invoke<SyncDevice[]>("sync_devices"),
  /** Whether the destination holds History Sync (deleting it turns sync off). */
  holds: (destinationId: string) => invoke<boolean>("sync_holds", { destinationId }),
};

const offStatus: SyncStatus = {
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

export const useSyncStatus = () => useLive<SyncStatus>(syncApi.status, [syncEvents.syncChanged, events.destinationsChanged], offStatus);

export const useSyncDevices = () => useLive<SyncDevice[]>(syncApi.devices, [syncEvents.syncChanged], []);

/** "Synced just now" / "Synced N minutes ago" / "Synced at 14:05". */
function syncedText(at: number, now: number, locale: string, t: Translate): string {
  const minutes = Math.floor((now - at) / 60_000);
  if (minutes < 1) return t("Synced just now");
  if (minutes < 60) return minutes === 1 ? t("Synced 1 minute ago") : t("Synced {0} minutes ago", minutes);
  const time = new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit" }).format(new Date(at));
  return t("Synced at {0}", time);
}

export function pauseText(pause: SyncPause, t: Translate): string {
  switch (pause.kind) {
    case "passphraseChanged":
      return pause.by
        ? t("The sync passphrase was changed on {0}. Enter the new passphrase.", pause.by)
        : t("The sync passphrase was changed on another device. Enter the new passphrase.");
    case "reset":
      return t("Sync was reset on another device.");
    case "removed":
      return pause.by ? t("This device was removed from History Sync on {0}.", pause.by) : t("This device was removed from History Sync on another device.");
    case "newer":
      return t("This sync was set up by a newer version of Aktar. Update Aktar to use it.");
    case "damaged":
      return t("The sync data is damaged. Delete the sync data and turn sync on again.");
    case "destinationGone":
      return t("The sync destination was removed from this device. Turn sync on again to pick another.");
    case "keyMissing":
      return t("Enter the sync passphrase again: the key isn’t in this computer’s credential store any more.");
  }
}

/** The status line, and the notices under it. */
export function statusLines(status: SyncStatus, t: Translate, locale: string, now = Date.now()): { main: string; notices: string[] } {
  let main: string;
  if (status.pause) {
    main = pauseText(status.pause, t);
  } else if (status.state === "running") {
    main = status.merging ? t("Merging {0} uploads from {1} devices…", status.merging[0].toLocaleString(locale), status.merging[1]) : t("Syncing…");
  } else if (status.state === "offline") {
    main = t("Waiting for the network");
  } else if (status.state === "error" && status.error) {
    const minutes = status.retryAt ? Math.max(1, Math.round((status.retryAt - now) / 60_000)) : null;
    main = minutes ? t("{0} Retrying in {1} minutes.", status.error, minutes) : status.error;
  } else if (status.lastSyncAt) {
    main = syncedText(status.lastSyncAt, now, locale, t);
  } else {
    main = t("Not synced yet");
  }
  const notices: string[] = [];
  if (status.notices.newer) notices.push(t("Another device uses a newer version of Aktar. Update Aktar here to sync everything."));
  for (const device of status.notices.damaged) notices.push(t("Some sync data from {0} couldn’t be read.", device));
  if (status.notices.clockDevice && status.notices.clockHours) {
    notices.push(t("{0}’s clock is ahead by about {1} hours; its changes may win over newer ones until it’s fixed.", status.notices.clockDevice, status.notices.clockHours));
  }
  if (status.notices.cloned) notices.push(t("This device now syncs as a new device (its data was copied from another one)."));
  return { main, notices };
}
