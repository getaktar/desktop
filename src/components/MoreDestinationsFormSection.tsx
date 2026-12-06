import { Button, Field, Input, Link, MessageBar, MessageBarBody, Select, Spinner, Text } from "@fluentui/react-components";
import { useEffect, useState } from "react";

import {
  api,
  errorMessage,
  events,
  type DestinationConfig,
  type ImmichLinks,
  type NextcloudLinks,
  type PcloudSignIn,
  type ProviderPreset,
} from "../lib/api";
import { useTauriEvent } from "../lib/hooks";
import { useI18n, type Translate } from "../lib/i18n";
import type { UploadProviderPreset } from "../lib/uploadProviders";

/** Where a GitHub destination's links come from (docs/more-destinations.md,
 * "GitHub repository"): jsDelivr, raw.githubusercontent.com, or a Public
 * Base URL of the user's own (GitHub Pages, a CDN). */
export type GithubLinkStyle = "jsdelivr" | "raw" | "custom";

/** The settings of the kinds this section shows that aren't fields every
 * destination has. */
export interface MoreSettings {
  nextcloudServer: string;
  nextcloudFolder: string;
  /** From Test Connection; empty until then. */
  nextcloudUserId: string;
  nextcloudLinks: NextcloudLinks;
  githubBranch: string;
  githubLinks: GithubLinkStyle;
  immichLinks: ImmichLinks;
}

export const defaultNextcloudFolder = "Aktar";
export const defaultGithubTemplate = "images/{year}/{month}/{filename}.{ext}";
export const githubApi = "https://api.github.com";
export const defaultPcloudFolder = "/Aktar";

/** The presets this section has the connection fields of. */
export const morePresets: ProviderPreset[] = ["nextcloud", "github", "immich", "pcloud", "localFolder"];

/** The section's settings as a saved destination has them. */
export function moreSettingsOf(config: DestinationConfig | null): MoreSettings {
  return {
    nextcloudServer: config?.nextcloud?.server ?? "",
    nextcloudFolder: config?.nextcloud?.folder ?? defaultNextcloudFolder,
    nextcloudUserId: config?.nextcloud?.userId ?? "",
    nextcloudLinks: config?.nextcloud?.links ?? "page",
    githubBranch: config?.githubBranch ?? "",
    githubLinks: config?.preset === "github" ? githubLinkStyleOf(config.publicBaseURL) : "jsdelivr",
    immichLinks: config?.immichLinks ?? "page",
  };
}

function githubLinkStyleOf(publicBaseURL: string): GithubLinkStyle {
  const url = publicBaseURL.trim().toLowerCase();
  if (url === "" || url.startsWith("https://cdn.jsdelivr.net/gh/")) return "jsdelivr";
  if (url.startsWith("https://raw.githubusercontent.com/")) return "raw";
  return "custom";
}

/** `owner/repo` from what was typed or pasted: `owner/repo`, or a
 * github.com address of the repository or anything in it. */
export function normalizedGithubRepo(raw: string): string {
  const trimmed = raw.trim();
  const match = /^(?:https?:\/\/)?(?:www\.)?github\.com\/([^/\s]+)\/([^/\s#?]+)/i.exec(trimmed);
  const repo = match ? `${match[1]}/${match[2]}` : trimmed;
  return repo.replace(/\.git$/i, "").replace(/^\/+|\/+$/g, "");
}

/** Whether `owner/repo` can be a repository. */
export const isGithubRepo = (repo: string) => /^[A-Za-z0-9-]+\/[A-Za-z0-9._-]+$/.test(repo);

/** The Public Base URL a link style makes; the custom one is the field's. */
export function githubPublicBaseURL(style: GithubLinkStyle, repo: string, branch: string, custom: string): string {
  if (style === "custom") return custom.trim();
  if (!isGithubRepo(repo) || !branch.trim()) return "";
  return style === "jsdelivr" ? `https://cdn.jsdelivr.net/gh/${repo}@${branch.trim()}` : `https://raw.githubusercontent.com/${repo}/${branch.trim()}`;
}

/** The WebDAV folder of a Nextcloud destination (what Rust builds too). */
export function nextcloudEndpoint(server: string, userId: string, folder: string): string {
  const base = server.trim().replace(/\/+$/, "");
  const user = userId.trim();
  if (!base || !user) return "";
  const path = folder
    .split("/")
    .map((segment) => segment.trim())
    .filter(Boolean)
    .map(encodeURIComponent)
    .join("/");
  return `${base}/remote.php/dav/files/${encodeURIComponent(user)}/${path}`;
}

/** Why a server address can't be used, or null: https, except on this
 * computer. */
export function serverAddressProblem(raw: string, t: Translate): string | null {
  const trimmed = raw.trim();
  if (trimmed === "") return null;
  try {
    const url = new URL(trimmed.includes("://") ? trimmed : `https://${trimmed}`);
    if (url.protocol === "https:" && url.hostname) return null;
    const local = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname.toLowerCase());
    if (url.protocol === "http:" && local) return null;
    if (url.protocol === "http:") return t("The Server URL has to start with https://. Only localhost can use http://.");
  } catch {
    // Reported below.
  }
  return t("Enter the server’s address, such as https://cloud.example.com.");
}

interface Props {
  preset: ProviderPreset;
  existing: DestinationConfig | null;
  endpoint: string;
  onEndpointChange: (endpoint: string) => void;
  bucket: string;
  onBucketChange: (bucket: string) => void;
  publicBaseURL: string;
  onPublicBaseURLChange: (url: string) => void;
  login: string;
  onLoginChange: (login: string) => void;
  secret: string;
  onSecretChange: (secret: string) => void;
  more: MoreSettings;
  onMoreChange: (patch: Partial<MoreSettings>) => void;
  /** Why the Folder (local) or server can't be used, or null. */
  problem: string | null;
}

/** Connection, credentials and links of Nextcloud, GitHub, Immich, pCloud
 * and a local folder (the Mac repo's docs/more-destinations.md). FTP, FTPS
 * and SCP share the SFTP fields in the destination form. */
export function MoreDestinationsFormSection(props: Props) {
  switch (props.preset) {
    case "nextcloud":
      return <NextcloudFields {...props} />;
    case "github":
      return <GithubFields {...props} />;
    case "immich":
      return <ImmichFields {...props} />;
    case "pcloud":
      return <PcloudFields {...props} />;
    case "localFolder":
      return <LocalFolderFields {...props} />;
    default:
      return null;
  }
}

function SecretField({ label, value, onChange, existing, hint }: { label: string; value: string; onChange: (value: string) => void; existing: boolean; hint?: React.JSX.Element | string }) {
  const { t } = useI18n();
  return (
    <Field label={label} required={!existing} hint={hint}>
      <Input type="password" value={value} placeholder={existing ? t("Unchanged") : undefined} autoComplete="off" onChange={(_, data) => onChange(data.value)} />
    </Field>
  );
}

function NextcloudFields({ existing, login, onLoginChange, secret, onSecretChange, publicBaseURL, onPublicBaseURLChange, more, onMoreChange, problem }: Props) {
  const { t } = useI18n();
  const davURL = more.nextcloudUserId ? nextcloudEndpoint(more.nextcloudServer, more.nextcloudUserId, more.nextcloudFolder) : "";
  const securityPage = more.nextcloudServer.trim() ? `${more.nextcloudServer.trim().replace(/\/+$/, "")}/settings/user/security` : null;
  return (
    <>
      <Text weight="semibold" className="form-heading">
        {t("Connection")}
      </Text>
      <div className="form-group">
        <Field label={t("Server")} required validationMessage={problem ?? undefined}>
          <Input
            value={more.nextcloudServer}
            placeholder="https://cloud.example.com"
            spellCheck={false}
            // Another server has its own user id.
            onChange={(_, data) => onMoreChange({ nextcloudServer: data.value, nextcloudUserId: "" })}
          />
        </Field>
        <Field label={t("Folder")} hint={davURL ? t("WebDAV address: {0}", davURL) : t("A folder in your Nextcloud files; it’s made when it isn’t there.")}>
          <Input value={more.nextcloudFolder} placeholder={defaultNextcloudFolder} spellCheck={false} onChange={(_, data) => onMoreChange({ nextcloudFolder: data.value })} />
        </Field>
      </div>
      <Text weight="semibold" className="form-heading">
        {t("Credentials")}
      </Text>
      <div className="form-group">
        <Field label={t("Login")} required={!existing}>
          <Input
            value={login}
            placeholder={existing ? t("Unchanged") : undefined}
            autoComplete="off"
            spellCheck={false}
            onChange={(_, data) => {
              onLoginChange(data.value);
              onMoreChange({ nextcloudUserId: "" });
            }}
          />
        </Field>
        <SecretField
          label={t("App Password")}
          value={secret}
          onChange={onSecretChange}
          existing={existing !== null}
          hint={
            <>
              {t("Make one in Nextcloud under Settings > Security > Devices & sessions. It’s required with two-factor sign-in.")}{" "}
              {securityPage && (
                <Link href={securityPage} target="_blank">
                  {t("Open Security Settings")}
                </Link>
              )}
            </>
          }
        />
      </div>
      <Text weight="semibold" className="form-heading">
        {t("Links")}
      </Text>
      <div className="form-group">
        <Field label={t("Links")}>
          <Select value={more.nextcloudLinks} onChange={(_, data) => onMoreChange({ nextcloudLinks: data.value as NextcloudLinks })}>
            <option value="page">{t("Share page")}</option>
            <option value="download">{t("Direct download")}</option>
            <option value="publicBaseURL">{t("Public Base URL")}</option>
          </Select>
        </Field>
        {more.nextcloudLinks === "publicBaseURL" ? (
          <Field label={t("Public Base URL")} required hint={t("The web address this folder is served from. A file’s path in the folder is added to it for its link.")}>
            <Input value={publicBaseURL} placeholder="files.example.com" spellCheck={false} onChange={(_, data) => onPublicBaseURLChange(data.value)} />
          </Field>
        ) : (
          <Text size={200} className="secondary">
            {t("Each upload gets a public share link from Nextcloud. Share pages, galleries and encrypted links need Public Base URL links.")}
          </Text>
        )}
      </div>
    </>
  );
}

function GithubFields({ existing, bucket, onBucketChange, secret, onSecretChange, publicBaseURL, onPublicBaseURLChange, more, onMoreChange }: Props) {
  const { t } = useI18n();
  const repo = normalizedGithubRepo(bucket);
  const repoProblem = bucket.trim() !== "" && !isGithubRepo(repo) ? t("Enter the repository as owner/repo, or paste its github.com address.") : null;
  const made = githubPublicBaseURL(more.githubLinks, repo, more.githubBranch, publicBaseURL);
  return (
    <>
      <Text weight="semibold" className="form-heading">
        {t("Connection")}
      </Text>
      <div className="form-group">
        <Field label={t("Repository")} required validationMessage={repoProblem ?? undefined}>
          <Input
            value={bucket}
            placeholder="owner/repo"
            spellCheck={false}
            onChange={(_, data) => onBucketChange(data.value)}
            onBlur={() => repo !== bucket && isGithubRepo(repo) && onBucketChange(repo)}
          />
        </Field>
        <Field label={t("Branch")} required hint={t("Test Connection fills in the repository’s default branch.")}>
          <Input value={more.githubBranch} placeholder="main" spellCheck={false} onChange={(_, data) => onMoreChange({ githubBranch: data.value })} />
        </Field>
        <SecretField
          label={t("Token")}
          value={secret}
          onChange={onSecretChange}
          existing={existing !== null}
          hint={
            <>
              {t("A fine-grained personal access token for this repository with Contents: Read and write.")}{" "}
              <Link href="https://github.com/settings/personal-access-tokens/new" target="_blank">
                {t("Create a Token")}
              </Link>
            </>
          }
        />
        <Text size={200} className="secondary">
          {t("Every upload is a commit. Deleted files stay in the repository’s history.")}
        </Text>
      </div>
      <Text weight="semibold" className="form-heading">
        {t("Links")}
      </Text>
      <div className="form-group">
        <Field label={t("Links")}>
          <Select value={more.githubLinks} onChange={(_, data) => onMoreChange({ githubLinks: data.value as GithubLinkStyle })}>
            <option value="jsdelivr">jsDelivr</option>
            <option value="raw">raw.githubusercontent.com</option>
            <option value="custom">{t("Custom")}</option>
          </Select>
        </Field>
        {more.githubLinks === "custom" ? (
          <Field label={t("Public Base URL")} required hint={t("For GitHub Pages: https://owner.github.io/repo")}>
            <Input value={publicBaseURL} placeholder="https://owner.github.io/repo" spellCheck={false} onChange={(_, data) => onPublicBaseURLChange(data.value)} />
          </Field>
        ) : (
          made && (
            <Text size={200} className="mono selectable break secondary">
              {made}
            </Text>
          )
        )}
        {more.githubLinks === "raw" && (
          <Text size={200} className="secondary">
            {t("raw.githubusercontent.com serves every file as text: images show, web pages don’t.")}
          </Text>
        )}
        {more.githubLinks === "jsdelivr" && (
          <Text size={200} className="secondary">
            {t("jsDelivr keeps a file for up to 12 hours after it changes, and doesn’t serve files over 20 MB.")}
          </Text>
        )}
      </div>
    </>
  );
}

function ImmichFields({ existing, endpoint, onEndpointChange, secret, onSecretChange, publicBaseURL, onPublicBaseURLChange, more, onMoreChange, problem }: Props) {
  const { t } = useI18n();
  return (
    <>
      <Text weight="semibold" className="form-heading">
        {t("Connection")}
      </Text>
      <div className="form-group">
        <Field label={t("Server")} required validationMessage={problem ?? undefined}>
          <Input value={endpoint} placeholder="https://photos.example.com" spellCheck={false} onChange={(_, data) => onEndpointChange(data.value)} />
        </Field>
        <SecretField
          label={t("API Key")}
          value={secret}
          onChange={onSecretChange}
          existing={existing !== null}
          hint={t("Make one in Immich under Account Settings > API Keys, with permission to upload, share and delete assets.")}
        />
        <Text size={200} className="secondary">
          {t("Immich takes only photos and videos.")}
        </Text>
      </div>
      <Text weight="semibold" className="form-heading">
        {t("Links")}
      </Text>
      <div className="form-group">
        <Field label={t("Links")}>
          <Select value={more.immichLinks} onChange={(_, data) => onMoreChange({ immichLinks: data.value as ImmichLinks })}>
            <option value="page">{t("Share page")}</option>
            <option value="original">{t("Original file")}</option>
          </Select>
        </Field>
        <Field label={t("Public Base URL")} hint={t("The address shared links use, when it isn’t the server’s. Test Connection fills in Immich’s External Domain.")}>
          <Input value={publicBaseURL} placeholder={endpoint.trim() || "https://photos.example.com"} spellCheck={false} onChange={(_, data) => onPublicBaseURLChange(data.value)} />
        </Field>
      </div>
    </>
  );
}

function PcloudFields({ existing, endpoint, onEndpointChange, bucket, onBucketChange, secret, onSecretChange }: Props) {
  const { t } = useI18n();
  const [configured, setConfigured] = useState<boolean | null>(null);
  const [signingIn, setSigningIn] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.pcloudConfigured().then(setConfigured).catch(() => setConfigured(false));
  }, []);
  useTauriEvent<PcloudSignIn>(events.pcloudSignedIn, (event) => {
    setSigningIn(false);
    setError(null);
    onSecretChange(event.payload.accessToken);
    onEndpointChange(event.payload.hostname);
  });
  const signIn = async () => {
    setError(null);
    setSigningIn(true);
    try {
      await api.pcloudSignIn();
    } catch (failure) {
      setSigningIn(false);
      setError(errorMessage(failure));
    }
  };
  const signedIn = secret !== "" || (existing?.preset === "pcloud" && endpoint.trim() !== "");
  return (
    <>
      <Text weight="semibold" className="form-heading">
        {t("Connection")}
      </Text>
      <div className="form-group">
        <div className="inline-row">
          <Button disabled={configured !== true || signingIn} icon={signingIn ? <Spinner size="tiny" /> : undefined} onClick={() => void signIn()}>
            {signedIn ? t("Sign In Again") : t("Sign in with pCloud")}
          </Button>
          {signedIn && endpoint.trim() && (
            <Text size={200} className="secondary">
              {t("Signed in ({0})", endpoint.trim())}
            </Text>
          )}
        </div>
        {configured === false && (
          <Text size={200} className="secondary">
            {t("Not configured in this build")}
          </Text>
        )}
        {signingIn && (
          <Text size={200} className="secondary">
            {t("Finish signing in in your browser.")}
          </Text>
        )}
        {error && (
          <Text size={200} className="text-error">
            {error}
          </Text>
        )}
        <Field label={t("Folder")} hint={t("A folder in your pCloud; it’s made when it isn’t there.")}>
          <Input value={bucket} placeholder={defaultPcloudFolder} spellCheck={false} onChange={(_, data) => onBucketChange(data.value)} />
        </Field>
        <Text size={200} className="secondary">
          {t("Links are pCloud’s public links: a page with a download button.")}
        </Text>
      </div>
    </>
  );
}

function LocalFolderFields({ endpoint, onEndpointChange, publicBaseURL, onPublicBaseURLChange, problem }: Props) {
  const { t } = useI18n();
  const [error, setError] = useState<string | null>(null);
  const choose = async () => {
    setError(null);
    try {
      const path = await api.chooseLocalFolder();
      if (path) onEndpointChange(path);
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };
  return (
    <>
      <Text weight="semibold" className="form-heading">
        {t("Folder")}
      </Text>
      <div className="form-group">
        <Field label={t("Folder")} required validationMessage={problem ?? error ?? undefined}>
          <div className="inline-row">
            <Input className="grow" value={endpoint} placeholder={"C:\\inetpub\\files"} spellCheck={false} onChange={(_, data) => onEndpointChange(data.value)} />
            <Button onClick={() => void choose()}>{t("Choose Folder…")}</Button>
          </div>
        </Field>
        <Text size={200} className="secondary">
          {t("Uploads are copied into this folder: one a web server serves, a synced folder such as OneDrive or Dropbox, or a network share. For a synced folder, the upload is done once the copy is there; syncing happens later.")}
        </Text>
        <Field label={t("Public Base URL")} hint={t("Optional: the web address this folder is served from. Without one, links are file:// addresses that only work on this computer.")}>
          <Input value={publicBaseURL} placeholder="https://files.example.com" spellCheck={false} onChange={(_, data) => onPublicBaseURLChange(data.value)} />
        </Field>
      </div>
    </>
  );
}

/** A custom uploader filled in from the upload provider list (Imgur): only
 * the name and token are asked for; "Edit as Custom Uploader" opens the
 * full request. */
export function UploadProviderFormSection({
  provider,
  token,
  onTokenChange,
  hasSavedToken,
  onEditAsCustom,
}: {
  provider: UploadProviderPreset;
  token: string;
  onTokenChange: (token: string) => void;
  hasSavedToken: boolean;
  onEditAsCustom: () => void;
}) {
  const { t } = useI18n();
  return (
    <>
      <Text weight="semibold" className="form-heading">
        {provider.name}
      </Text>
      <div className="form-group">
        <Field
          label={t(provider.token.label)}
          required={provider.token.required && !hasSavedToken}
          hint={
            provider.token.help ? (
              <>
                {provider.id === "imgur" ? t("Register an application with Imgur (Anonymous usage without user authorization) and paste its Client ID.") : null}{" "}
                <Link href={provider.token.help} target="_blank">
                  {provider.token.help}
                </Link>
              </>
            ) : undefined
          }
        >
          <Input type="password" value={token} placeholder={hasSavedToken ? t("Unchanged") : undefined} autoComplete="off" onChange={(_, data) => onTokenChange(data.value)} />
        </Field>
        {(provider.notes ?? []).map((note) => (
          <Text key={note} size={200} className="secondary">
            {t(note)}
          </Text>
        ))}
        {provider.id === "imgur" && (
          <MessageBar intent="info" layout="multiline">
            <MessageBarBody>{t("Imgur takes only images.")}</MessageBarBody>
          </MessageBar>
        )}
        <div>
          <Button size="small" onClick={onEditAsCustom}>
            {t("Edit as Custom Uploader")}
          </Button>
        </div>
      </div>
    </>
  );
}
