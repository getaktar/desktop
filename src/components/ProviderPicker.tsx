import { Button, Dialog, DialogActions, DialogBody, DialogContent, DialogSurface, DialogTitle, Link, Text } from "@fluentui/react-components";
import {
  BoxRegular,
  ChevronRightRegular,
  CloudRegular,
  CodeRegular,
  DatabaseRegular,
  FolderRegular,
  GlobeRegular,
  ImageMultipleRegular,
  ServerRegular,
  ShieldLockRegular,
  SparkleRegular,
} from "@fluentui/react-icons";

import type { ProviderPreset } from "../lib/api";
import { providerName } from "../lib/format";
import { usePresetInfos } from "../lib/hooks";
import { useI18n } from "../lib/i18n";

/** What "Connect Storage" / "Add Destination" picked. */
export type ProviderPick = { kind: "quickR2" } | { kind: "preset"; preset: ProviderPreset } | { kind: "importFile" };

const s3Presets: ProviderPreset[] = ["amazonS3", "backblazeB2", "minIO", "digitalOceanSpaces", "customS3"];

/** Shown until `storage_presets` answers. */
const fallbackOthers: ProviderPreset[] = ["webdav", "nextcloud", "sftp", "ftp", "ftps", "scp", "github", "immich", "localFolder", "customHTTP"];

/** A provider's icon in the picker, the form header and the panel. */
export function ProviderGlyph({ preset, size = 18 }: { preset: ProviderPreset; size?: number }) {
  switch (preset) {
    case "cloudflareR2":
      return <span className="r2-glyph">R2</span>;
    case "amazonS3":
      return <BoxRegular fontSize={size} />;
    case "minIO":
    case "customS3":
      return <DatabaseRegular fontSize={size} />;
    case "webdav":
    case "sftp":
    case "ftp":
    case "scp":
      return <ServerRegular fontSize={size} />;
    case "ftps":
      return <ShieldLockRegular fontSize={size} />;
    case "github":
      return <CodeRegular fontSize={size} />;
    case "immich":
      return <ImageMultipleRegular fontSize={size} />;
    case "localFolder":
      return <FolderRegular fontSize={size} />;
    case "customHTTP":
      return <GlobeRegular fontSize={size} />;
    default:
      return <CloudRegular fontSize={size} />;
  }
}

/** The provider grid before the destination form: R2's quick setup on top,
 * then the S3-compatible providers and the other protocols. */
export function ProviderPickerDialog({
  open,
  allowsImport = false,
  onPick,
  onCancel,
}: {
  open: boolean;
  /** Shows "Import from ShareX, PicGo or uPic…" in the footer. */
  allowsImport?: boolean;
  onPick: (pick: ProviderPick) => void;
  onCancel: () => void;
}) {
  const { t } = useI18n();
  const infos = usePresetInfos();
  const others =
    infos.length > 0
      ? infos.map((info) => info.preset).filter((preset) => preset !== "cloudflareR2" && !s3Presets.includes(preset))
      : fallbackOthers;

  const tile = (preset: ProviderPreset) => (
    <button key={preset} type="button" className="provider-tile" onClick={() => onPick({ kind: "preset", preset })}>
      <span className="provider-tile-icon">
        <ProviderGlyph preset={preset} />
      </span>
      <span className="provider-tile-name">{providerName(preset, t)}</span>
    </button>
  );

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && onCancel()}>
      <DialogSurface className="provider-picker">
        <DialogBody>
          <DialogTitle className="provider-picker-title">
            {t("Connect Storage")}
            <Text as="p" size={200} className="secondary provider-picker-subtitle">
              {t("Pick where Aktar uploads. You can add more destinations later.")}
            </Text>
          </DialogTitle>
          <DialogContent className="provider-picker-content">
            <button type="button" className="quick-r2-card" onClick={() => onPick({ kind: "quickR2" })}>
              <span className="r2-tile">
                <ProviderGlyph preset="cloudflareR2" />
              </span>
              <span className="grow">
                <span className="quick-r2-title">
                  Cloudflare R2 <span className="quick-badge">{t("Quick setup")}</span>
                </span>
                <Text size={200} className="secondary" block>
                  {t("Free up to 10 GB. Aktar makes the bucket and keys with one API token.")}
                </Text>
              </span>
              <ChevronRightRegular className="secondary" />
            </button>

            <Text size={200} weight="semibold" className="secondary provider-group-title">
              {t("S3-Compatible")}
            </Text>
            <div className="provider-grid">{s3Presets.map(tile)}</div>

            <Text size={200} weight="semibold" className="secondary provider-group-title">
              {t("Other Protocols")}
            </Text>
            <div className="provider-grid">{others.map(tile)}</div>

            <button type="button" className="no-storage-card" onClick={() => onPick({ kind: "quickR2" })}>
              <SparkleRegular fontSize={18} className="accent-text" />
              <span className="grow">
                <Text weight="semibold" size={300} block>
                  {t("Don’t have storage yet?")}
                </Text>
                <Text size={200} className="secondary" block>
                  {t("Create a free Cloudflare R2 bucket step by step.")}
                </Text>
              </span>
            </button>
          </DialogContent>
          <DialogActions position="start">
            {allowsImport && <Link onClick={() => onPick({ kind: "importFile" })}>{t("Import from ShareX, PicGo or uPic…")}</Link>}
          </DialogActions>
          <DialogActions position="end">
            <Button appearance="secondary" onClick={onCancel}>
              {t("Cancel")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}
