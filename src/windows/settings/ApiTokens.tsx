// Settings > Integrations > API Tokens (the Mac repo's docs/api-tokens.md):
// the Default token and one named token per client, New Token…, Revoke,
// and the access log.

import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Field,
  Input,
  Radio,
  RadioGroup,
  Select,
  Text,
} from "@fluentui/react-components";
import { CopyRegular, KeyRegular } from "@fluentui/react-icons";
import { useEffect, useMemo, useState } from "react";

import { ConfirmDialog } from "../../components/Dialogs";
import { Card, CardRow, SettingsSection, ToggleRow } from "../../components/SettingsLayout";
import {
  api,
  errorMessage,
  events,
  type AccessLogEntry,
  type ApiTokenAccess,
  type ApiTokenInfo,
  type LocalApiState,
} from "../../lib/api";
import { formatDateTime } from "../../lib/format";
import { useFlag, useTauriEvent } from "../../lib/hooks";
import { useI18n, type Translate } from "../../lib/i18n";
import { dialogSubmit } from "../../lib/forms";

/** The Default token's name, as on the Mac: a name, so not translated. */
const DEFAULT_TOKEN_NAME = "Default";

export function accessLabel(access: ApiTokenAccess, t: Translate) {
  return access === "full" ? t("Full access") : t("Read only");
}

function tokenDetails(token: ApiTokenInfo, t: Translate, locale: string) {
  const date = (iso: string) => new Date(iso).toLocaleDateString(locale, { dateStyle: "medium" });
  const parts = [accessLabel(token.access, t)];
  if (token.createdAt) parts.push(t("Created {0}", date(token.createdAt)));
  const lastUsed = token.lastUsedAt ? formatDateTime(Date.parse(token.lastUsedAt), locale) : t("Never");
  parts.push(t("Last used {0}", lastUsed));
  return parts.join(" · ");
}

export function ApiTokensSection({ state }: { state: LocalApiState }) {
  const { t, locale } = useI18n();
  const [creating, setCreating] = useState(false);
  const [showingLog, setShowingLog] = useState(false);
  const [revoking, setRevoking] = useState<ApiTokenInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  return (
    <SettingsSection title={t("API Tokens")}>
      <Card>
        {state.tokens.map((token) => (
          <CardRow
            key={token.id}
            icon={<KeyRegular fontSize={20} className="secondary" />}
            title={
              <span>
                {token.isDefault ? DEFAULT_TOKEN_NAME : token.name}{" "}
                <code className="secondary">{token.id.slice(0, 8)}</code>
              </span>
            }
            subtitle={tokenDetails(token, t, locale)}
          >
            {token.isDefault ? (
              <Button
                title={t("Create a new token. Anything already connected will have to connect again.")}
                onClick={() => api.regenerateApiToken()}
              >
                {t("Regenerate")}
              </Button>
            ) : (
              <Button onClick={() => setRevoking(token)}>{t("Revoke")}</Button>
            )}
          </CardRow>
        ))}
        <CardRow title={t("Older plugins and the Raycast extension may only work with the Default token. Update them to use a token of their own.")}>
          <Button onClick={() => setCreating(true)}>{t("New Token…")}</Button>
          <Button onClick={() => setShowingLog(true)}>{t("Access Log…")}</Button>
        </CardRow>
        <ToggleRow
          title={t("Keep an Access Log")}
          subtitle={t("Note which token made each request, without file names or searches. Turning it off deletes the log.")}
          checked={state.keepAccessLog}
          onChange={(keep) => api.setKeepApiAccessLog(keep)}
        />
      </Card>
      {error && <Text className="text-error">{error}</Text>}

      <NewTokenDialog open={creating} onClose={() => setCreating(false)} />
      <AccessLogDialog open={showingLog} state={state} onClose={() => setShowingLog(false)} />
      <ConfirmDialog
        open={revoking !== null}
        title={t("Revoke “{0}”?", revoking?.name ?? "")}
        message={t("Apps that use this token can’t reach Aktar any more.")}
        confirmLabel={t("Revoke")}
        destructive
        onCancel={() => setRevoking(null)}
        onConfirm={() => {
          const token = revoking;
          setRevoking(null);
          if (!token) return;
          setError(null);
          api.revokeApiToken(token.id).catch((failure) => setError(errorMessage(failure)));
        }}
      />
    </SettingsSection>
  );
}

function NewTokenDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useI18n();
  const [name, setName] = useState("");
  const [access, setAccess] = useState<ApiTokenAccess>("full");
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, flashCopied] = useFlag();

  useEffect(() => {
    if (!open) return;
    setName("");
    setAccess("full");
    setError(null);
    setCreated(null);
  }, [open]);

  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      setCreated(await api.createApiToken(name, access));
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  // The token is shown here once and never again: closing forgets it.
  const close = () => {
    setCreated(null);
    onClose();
  };

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && close()}>
      <DialogSurface>
        <form
          onSubmit={dialogSubmit(() => {
            if (created) close();
            else if (!busy && name.trim()) void create();
          })}
        >
          <DialogBody>
            <DialogTitle>{t("New Token")}</DialogTitle>
            {created ? (
              <DialogContent className="dialog-stack">
                <span>{t("Copy the token now. Aktar won’t show it again.")}</span>
                <code className="created-token selectable">{created}</code>
              </DialogContent>
            ) : (
              <DialogContent className="dialog-stack">
                <Field label={t("Name")} validationMessage={error ?? undefined}>
                  <Input
                    value={name}
                    placeholder={t("Raycast, VS Code…")}
                    maxLength={60}
                    autoFocus
                    onChange={(_, data) => {
                      setName(data.value);
                      setError(null);
                    }}
                  />
                </Field>
                <Field label={t("Access")}>
                  <RadioGroup value={access} onChange={(_, data) => setAccess(data.value as ApiTokenAccess)}>
                    <Radio value="full" label={accessLabel("full", t)} />
                    <Radio value="read" label={accessLabel("read", t)} />
                  </RadioGroup>
                </Field>
                <Text size={200} className="secondary">
                  {access === "full"
                    ? t("Can upload, delete and change files, like the Default token.")
                    : t("Can only list and look: uploads, destinations, buckets and thumbnails.")}
                </Text>
              </DialogContent>
            )}
            <DialogActions>
              {created ? (
                <>
                  <Button
                    icon={<CopyRegular />}
                    onClick={() => {
                      api.copySecret(created);
                      flashCopied();
                    }}
                  >
                    {copied ? t("Copied") : t("Copy")}
                  </Button>
                  <Button appearance="primary" type="submit">
                    {t("Done")}
                  </Button>
                </>
              ) : (
                <>
                  <Button appearance="secondary" onClick={close}>
                    {t("Cancel")}
                  </Button>
                  <Button appearance="primary" type="submit" disabled={busy || !name.trim()}>
                    {t("Create")}
                  </Button>
                </>
              )}
            </DialogActions>
          </DialogBody>
        </form>
      </DialogSurface>
    </Dialog>
  );
}

function AccessLogDialog({ open, state, onClose }: { open: boolean; state: LocalApiState; onClose: () => void }) {
  const { t, locale } = useI18n();
  const [entries, setEntries] = useState<AccessLogEntry[]>([]);
  const [client, setClient] = useState("");
  const [confirmingClear, setConfirmingClear] = useState(false);

  const reload = () => {
    if (open) api.apiAccessLog().then(setEntries, () => setEntries([]));
  };
  useEffect(reload, [open]);
  useTauriEvent(events.localApiChanged, reload);

  const clients = useMemo(() => {
    const names = new Map<string, string>();
    for (const token of state.tokens) names.set(token.id, token.isDefault ? DEFAULT_TOKEN_NAME : token.name);
    for (const entry of entries) if (entry.tokenId && !names.has(entry.tokenId)) names.set(entry.tokenId, entry.client ?? entry.tokenId);
    return [...names.entries()];
  }, [state.tokens, entries, t]);

  const shown = client ? entries.filter((entry) => entry.tokenId === client) : entries;

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && onClose()}>
      <DialogSurface className="access-log-dialog">
        <DialogBody>
          <DialogTitle>{t("Access Log")}</DialogTitle>
          <DialogContent className="dialog-stack">
            {!state.keepAccessLog ? (
              <Text className="secondary">{t("The access log is off.")}</Text>
            ) : (
              <>
                <Field label={t("Client")}>
                  <Select value={client} onChange={(_, data) => setClient(data.value)}>
                    <option value="">{t("All Clients")}</option>
                    {clients.map(([id, name]) => (
                      <option key={id} value={id}>
                        {name}
                      </option>
                    ))}
                  </Select>
                </Field>
                <div className="access-log-table">
                  <table>
                    <thead>
                      <tr>
                        <th>{t("Time")}</th>
                        <th>{t("Client")}</th>
                        <th>{t("Request")}</th>
                        <th>{t("Status")}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {shown.map((entry, index) => (
                        <tr key={`${entry.at}-${index}`}>
                          <td>{formatDateTime(Date.parse(entry.at), locale)}</td>
                          <td className={entry.client ? undefined : "secondary"}>
                            {entry.tokenId && (entry.client ?? "-")}
                          </td>
                          <td className="selectable">
                            {entry.method} {entry.path}
                          </td>
                          <td>{entry.status}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </>
            )}
          </DialogContent>
          <DialogActions>
            <Button disabled={!state.keepAccessLog || entries.length === 0} onClick={() => api.exportApiAccessLog().catch(() => {})}>
              {t("Export…")}
            </Button>
            <Button disabled={entries.length === 0} onClick={() => setConfirmingClear(true)}>
              {t("Clear")}
            </Button>
            <Button appearance="primary" onClick={onClose}>
              {t("Done")}
            </Button>
          </DialogActions>
        </DialogBody>
        {/* Inside the surface: as a second child of Dialog, Fluent would take
            the surface for a trigger and show it while the dialog is closed. */}
        <ConfirmDialog
          open={confirmingClear}
          title={t("Clear the access log?")}
          confirmLabel={t("Clear")}
          destructive
          onCancel={() => setConfirmingClear(false)}
          onConfirm={() => {
            setConfirmingClear(false);
            api.clearApiAccessLog().then(() => setEntries([]));
          }}
        />
      </DialogSurface>
    </Dialog>
  );
}
