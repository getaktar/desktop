// Settings > Sync (the Mac repo's docs/history-sync.md, "Settings UI"):
// turning History Sync on (Start or Join), its status, the devices, and
// changing the passphrase, turning off and deleting the sync data.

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
  Select,
  Spinner,
  Text,
} from "@fluentui/react-components";
import {
  ArrowSyncRegular,
  DesktopRegular,
  LaptopRegular,
  MoreHorizontalRegular,
  PhoneRegular,
  WarningFilled,
} from "@fluentui/react-icons";
import { useEffect, useState } from "react";

import { ConfirmDialog } from "../../components/Dialogs";
import { Card, CardRow, SettingsPage, SettingsSection } from "../../components/SettingsLayout";
import { api, errorMessage } from "../../lib/api";
import { useI18n, websiteURL } from "../../lib/i18n";
import { MIN_PASSPHRASE, statusLines, syncApi, useSyncDevices, useSyncStatus, type SyncDestination } from "../../lib/sync";

export function SyncSettings() {
  const { t, locale, language } = useI18n();
  const [status] = useSyncStatus();
  const [devices] = useSyncDevices();
  const [turningOn, setTurningOn] = useState(false);
  const [entering, setEntering] = useState(false);
  const [changing, setChanging] = useState(false);
  const [confirm, setConfirm] = useState<"off" | "reset" | null>(null);
  const [removing, setRemoving] = useState<{ id: string; name: string } | null>(null);
  const [alsoChange, setAlsoChange] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now());

  // "Synced N minutes ago" moves on.
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  const lines = statusLines(status, t, locale, now);
  const pause = status.pause?.kind;
  const thisDevice = t("This PC");

  return (
    <SettingsPage title={t("History Sync")} subtitle={t("Keep your upload history, tags, notes and short links the same on all your devices, through your own storage. Everything is encrypted with a passphrase only you know.")}>
      {!status.enabled ? (
        <SettingsSection title={t("History Sync")}>
          <Card>
            <CardRow title={t("Off")} subtitle={<Link onClick={() => api.openUrl(`${websiteURL(language)}guides/history-sync/`)}>{t("How it works")}</Link>}>
              <Button appearance="primary" onClick={() => setTurningOn(true)}>
                {t("Turn On…")}
              </Button>
            </CardRow>
          </Card>
          <Text size={200} className="secondary settings-note">
            {t(
              "History Sync keeps your upload history the same on your devices. It stores encrypted files in a folder named .aktar/sync in the storage you choose; nothing goes to Aktar or anyone else. They’re encrypted on your device with a key made from your passphrase, which never leaves your devices. They contain your history: file names, links, notes, tags, collections, short links, and the keys of encrypted links (text found in images stays on each device). Your storage provider can see how many sync files there are, their sizes and when they change, but not what’s in them. If your storage is public, anyone who finds the folder can download the encrypted files; without your passphrase they can’t read them, so choose a long one. Aktar can’t recover a forgotten passphrase: set a new one by resetting sync.",
            )}
          </Text>
        </SettingsSection>
      ) : (
        <>
          <SettingsSection title={t("Status")}>
            <Card>
              <CardRow
                icon={status.state === "running" ? <Spinner size="tiny" /> : pause || status.state === "error" ? <WarningFilled className="warning" /> : <ArrowSyncRegular />}
                title={lines.main}
                subtitle={lines.notices.length > 0 ? lines.notices.join(" ") : undefined}
              >
                {pause === "passphraseChanged" || pause === "keyMissing" ? (
                  <Button appearance="primary" onClick={() => setEntering(true)}>
                    {t("Enter Passphrase…")}
                  </Button>
                ) : pause === "reset" || pause === "removed" || pause === "destinationGone" || pause === "damaged" ? (
                  <Button
                    appearance="primary"
                    disabled={busy}
                    onClick={() =>
                      run(async () => {
                        await syncApi.turnOff();
                        setTurningOn(true);
                      })
                    }
                  >
                    {t("Turn On…")}
                  </Button>
                ) : (
                  <Button disabled={busy || status.state === "running"} onClick={() => run(syncApi.syncNow)}>
                    {t("Sync Now")}
                  </Button>
                )}
              </CardRow>
              <CardRow title={t("Sync destination: {0}", status.destinationName ?? "")}>
                <Button
                  disabled={busy}
                  onClick={() =>
                    run(async () => {
                      await syncApi.turnOff();
                      setTurningOn(true);
                    })
                  }
                >
                  {t("Change…")}
                </Button>
              </CardRow>
            </Card>
            {error && (
              <Text size={200} className="text-error">
                {error}
              </Text>
            )}
          </SettingsSection>

          <SettingsSection title={t("Devices")}>
            <Card>
              {devices.map((device) => (
                <CardRow
                  key={device.id}
                  icon={device.platform === "ios" || device.platform === "android" ? <PhoneRegular /> : device.platform === "macos" ? <LaptopRegular /> : <DesktopRegular />}
                  title={device.thisDevice ? thisDevice : device.name}
                  subtitle={[
                    platformName(device.platform),
                    device.app && `Aktar ${device.app}`,
                    device.lastSeen && t("Last seen {0}", new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(device.lastSeen))),
                    device.left && t("Turned sync off"),
                  ]
                    .filter(Boolean)
                    .join(" · ")}
                >
                  {!device.thisDevice && (
                    <Menu>
                      <MenuTrigger disableButtonEnhancement>
                        <Button appearance="subtle" icon={<MoreHorizontalRegular />} aria-label={t("More")} />
                      </MenuTrigger>
                      <MenuPopover>
                        <MenuList>
                          <MenuItem onClick={() => setRemoving({ id: device.id, name: device.name })}>{t("Remove…")}</MenuItem>
                        </MenuList>
                      </MenuPopover>
                    </Menu>
                  )}
                </CardRow>
              ))}
            </Card>
          </SettingsSection>

          <SettingsSection title={t("Manage")}>
            <Card>
              <CardRow title={t("Change Passphrase…")}>
                <Button disabled={busy || !!pause} onClick={() => setChanging(true)}>
                  {t("Change…")}
                </Button>
              </CardRow>
              <CardRow title={t("Turn Off…")} subtitle={t("Your history stays here and on your other devices.")}>
                <Button disabled={busy} onClick={() => setConfirm("off")}>
                  {t("Turn Off…")}
                </Button>
              </CardRow>
              <CardRow title={t("Delete Sync Data…")}>
                <Button className="destructive-outline" disabled={busy} onClick={() => setConfirm("reset")}>
                  {t("Delete Sync Data…")}
                </Button>
              </CardRow>
            </Card>
          </SettingsSection>
        </>
      )}

      {turningOn && <TurnOnDialog onClose={() => setTurningOn(false)} />}
      {entering && <PassphraseDialog onClose={() => setEntering(false)} />}
      {changing && <ChangePassphraseDialog onClose={() => setChanging(false)} />}
      <ConfirmDialog
        open={confirm === "off"}
        title={t("Turn off History Sync on this device?")}
        message={t("Your history stays here and on your other devices.")}
        confirmLabel={t("Turn Off")}
        onCancel={() => setConfirm(null)}
        onConfirm={() => {
          setConfirm(null);
          run(syncApi.turnOff);
        }}
      />
      <ConfirmDialog
        open={confirm === "reset"}
        title={t("Delete History Sync data from {0}?", status.destinationName ?? "")}
        message={t("Sync stops on all your devices. History on each device is kept.")}
        confirmLabel={t("Delete Sync Data")}
        destructive
        onCancel={() => setConfirm(null)}
        onConfirm={() => {
          setConfirm(null);
          run(syncApi.reset);
        }}
      />
      <Dialog open={removing !== null} onOpenChange={(_, data) => !data.open && setRemoving(null)}>
        <DialogSurface>
          <DialogBody>
            <DialogTitle>{t("Remove {0} from History Sync?", removing?.name ?? "")}</DialogTitle>
            <DialogContent className="dialog-stack">
              <Text>
                {t("Its synced history stays on your other devices. If the device is lost or not yours any more, also change the passphrase: otherwise it can still read sync data.")}
              </Text>
              <Checkbox checked={alsoChange} onChange={(_, data) => setAlsoChange(!!data.checked)} label={t("Also change the passphrase")} />
            </DialogContent>
            <DialogActions>
              <Button onClick={() => setRemoving(null)}>{t("Cancel")}</Button>
              <Button
                appearance="primary"
                className="destructive"
                onClick={() => {
                  const target = removing;
                  setRemoving(null);
                  if (!target) return;
                  run(async () => {
                    await syncApi.removeDevice(target.id);
                    if (alsoChange) setChanging(true);
                  });
                }}
              >
                {t("Remove")}
              </Button>
            </DialogActions>
          </DialogBody>
        </DialogSurface>
      </Dialog>
    </SettingsPage>
  );
}

function platformName(platform: string): string {
  switch (platform) {
    case "macos":
      return "macOS";
    case "windows":
      return "Windows";
    case "linux":
      return "Linux";
    case "ios":
      return "iOS";
    case "android":
      return "Android";
    default:
      return platform;
  }
}

/** A passphrase field with its length check. */
function usePassphraseLength(passphrase: string) {
  const [length, setLength] = useState(0);
  useEffect(() => {
    let current = true;
    syncApi
      .passphraseLength(passphrase)
      .then((count) => current && setLength(count))
      .catch(() => {});
    return () => {
      current = false;
    };
  }, [passphrase]);
  return length;
}

/** Turn On: the destination, the probe, then Start (passphrase twice, or
 * Suggest) or Join (once). */
export function TurnOnDialog({ onClose, destinationId }: { onClose: () => void; destinationId?: string }) {
  const { t } = useI18n();
  const [destinations, setDestinations] = useState<SyncDestination[]>([]);
  const [picked, setPicked] = useState(destinationId ?? "");
  const [step, setStep] = useState<"pick" | "start" | "join">("pick");
  const [passphrase, setPassphrase] = useState("");
  const [repeat, setRepeat] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const length = usePassphraseLength(passphrase);

  useEffect(() => {
    syncApi
      .destinations()
      .then((list) => {
        setDestinations(list);
        setPicked((current) => current || list.find((destination) => destination.eligible)?.id || "");
      })
      .catch(() => {});
  }, []);

  const name = destinations.find((destination) => destination.id === picked)?.name ?? "";

  const inspect = async () => {
    setBusy(t("Checking {0}…", name));
    setError(null);
    try {
      const { exists } = await syncApi.inspect(picked);
      setStep(exists ? "join" : "start");
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(null);
    }
  };

  const finish = async () => {
    setBusy(t("Checking passphrase…"));
    setError(null);
    try {
      if (step === "start") await syncApi.start(picked, passphrase);
      else await syncApi.join(picked, passphrase);
      onClose();
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(null);
    }
  };

  const tooShort = length < MIN_PASSPHRASE;
  const mismatch = step === "start" && repeat !== passphrase;
  return (
    <Dialog open onOpenChange={(_, data) => !data.open && !busy && onClose()}>
      <DialogSurface>
        <DialogBody>
          <DialogTitle>
            {step === "pick" ? t("Turn On History Sync") : step === "start" ? t("Start History Sync in {0}", name) : t("Join the History Sync in {0}", name)}
          </DialogTitle>
          <DialogContent className="dialog-stack">
            {step === "pick" ? (
              <Field label={t("Sync destination")} hint={t("All your devices point at the same storage. Only destinations that can list and read files back can hold sync.")}>
                <Select value={picked} onChange={(_, data) => setPicked(data.value)}>
                  {destinations.map((destination) => (
                    <option key={destination.id} value={destination.id} disabled={!destination.eligible}>
                      {destination.reason ? `${destination.name} (${destination.reason})` : destination.name}
                    </option>
                  ))}
                </Select>
              </Field>
            ) : (
              <>
                <Field
                  label={t("Sync passphrase")}
                  validationState={passphrase && tooShort ? "error" : "none"}
                  validationMessage={passphrase && tooShort ? t("Use at least {0} characters.", MIN_PASSPHRASE) : undefined}
                >
                  <Input type={step === "start" ? "text" : "password"} value={passphrase} onChange={(_, data) => setPassphrase(data.value)} autoFocus />
                </Field>
                {step === "start" && (
                  <>
                    <Field
                      label={t("Repeat passphrase")}
                      validationState={repeat && mismatch ? "error" : "none"}
                      validationMessage={repeat && mismatch ? t("The passphrases don’t match.") : undefined}
                    >
                      <Input type="text" value={repeat} onChange={(_, data) => setRepeat(data.value)} />
                    </Field>
                    <div>
                      <Button
                        size="small"
                        onClick={() =>
                          syncApi.suggestPassphrase().then((suggested) => {
                            setPassphrase(suggested);
                            setRepeat(suggested);
                          })
                        }
                      >
                        {t("Suggest")}
                      </Button>
                    </div>
                    <Text size={200} weight="semibold">
                      {t("Write it down. Aktar can’t recover it; you’ll need it on your other devices.")}
                    </Text>
                  </>
                )}
              </>
            )}
            {busy && (
              <span className="inline-progress">
                <Spinner size="tiny" /> <Text size={200}>{busy}</Text>
              </span>
            )}
            {error && (
              <Text size={200} className="text-error">
                {error}
              </Text>
            )}
          </DialogContent>
          <DialogActions>
            <Button disabled={!!busy} onClick={onClose}>
              {t("Cancel")}
            </Button>
            {step === "pick" ? (
              <Button appearance="primary" disabled={!picked || !!busy} onClick={inspect}>
                {t("Continue")}
              </Button>
            ) : (
              <Button appearance="primary" disabled={tooShort || mismatch || !!busy} onClick={finish}>
                {step === "start" ? t("Start") : t("Join")}
              </Button>
            )}
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}

/** The new passphrase after it was changed elsewhere (or the key is gone). */
function PassphraseDialog({ onClose }: { onClose: () => void }) {
  const { t } = useI18n();
  const [passphrase, setPassphrase] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <Dialog open onOpenChange={(_, data) => !data.open && !busy && onClose()}>
      <DialogSurface>
        <DialogBody>
          <DialogTitle>{t("Enter Passphrase")}</DialogTitle>
          <DialogContent className="dialog-stack">
            <Field label={t("Sync passphrase")}>
              <Input type="password" value={passphrase} onChange={(_, data) => setPassphrase(data.value)} autoFocus />
            </Field>
            {busy && (
              <span className="inline-progress">
                <Spinner size="tiny" /> <Text size={200}>{t("Checking passphrase…")}</Text>
              </span>
            )}
            {error && (
              <Text size={200} className="text-error">
                {error}
              </Text>
            )}
          </DialogContent>
          <DialogActions>
            <Button disabled={busy} onClick={onClose}>
              {t("Cancel")}
            </Button>
            <Button
              appearance="primary"
              disabled={!passphrase || busy}
              onClick={async () => {
                setBusy(true);
                setError(null);
                try {
                  await syncApi.enterPassphrase(passphrase);
                  onClose();
                } catch (failure) {
                  setError(errorMessage(failure));
                } finally {
                  setBusy(false);
                }
              }}
            >
              {t("Continue")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}

/** Change Passphrase: the current one (not the stored key), the new one twice. */
function ChangePassphraseDialog({ onClose }: { onClose: () => void }) {
  const { t } = useI18n();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [repeat, setRepeat] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const length = usePassphraseLength(next);
  const tooShort = length < MIN_PASSPHRASE;
  return (
    <Dialog open onOpenChange={(_, data) => !data.open && !busy && onClose()}>
      <DialogSurface>
        <DialogBody>
          <DialogTitle>{t("Change Passphrase")}</DialogTitle>
          <DialogContent className="dialog-stack">
            <Field label={t("Current passphrase")}>
              <Input type="password" value={current} onChange={(_, data) => setCurrent(data.value)} autoFocus />
            </Field>
            <Field
              label={t("New passphrase")}
              validationState={next && tooShort ? "error" : "none"}
              validationMessage={next && tooShort ? t("Use at least {0} characters.", MIN_PASSPHRASE) : undefined}
            >
              <Input type="text" value={next} onChange={(_, data) => setNext(data.value)} />
            </Field>
            <Field
              label={t("Repeat passphrase")}
              validationState={repeat && repeat !== next ? "error" : "none"}
              validationMessage={repeat && repeat !== next ? t("The passphrases don’t match.") : undefined}
            >
              <Input type="text" value={repeat} onChange={(_, data) => setRepeat(data.value)} />
            </Field>
            <div>
              <Button
                size="small"
                onClick={() =>
                  syncApi.suggestPassphrase().then((suggested) => {
                    setNext(suggested);
                    setRepeat(suggested);
                  })
                }
              >
                {t("Suggest")}
              </Button>
            </div>
            <Text size={200} weight="semibold">
              {t("Write it down. Aktar can’t recover it; you’ll need it on your other devices.")}
            </Text>
            {busy && (
              <span className="inline-progress">
                <Spinner size="tiny" /> <Text size={200}>{t("Checking passphrase…")}</Text>
              </span>
            )}
            {error && (
              <Text size={200} className="text-error">
                {error}
              </Text>
            )}
          </DialogContent>
          <DialogActions>
            <Button disabled={busy} onClick={onClose}>
              {t("Cancel")}
            </Button>
            <Button
              appearance="primary"
              disabled={!current || tooShort || repeat !== next || busy}
              onClick={async () => {
                setBusy(true);
                setError(null);
                try {
                  await syncApi.changePassphrase(current, next);
                  onClose();
                } catch (failure) {
                  setError(errorMessage(failure));
                } finally {
                  setBusy(false);
                }
              }}
            >
              {t("Change Passphrase")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}
