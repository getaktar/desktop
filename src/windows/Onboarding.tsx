import { Button, Link, Text } from "@fluentui/react-components";
import { QrCodeRegular } from "@fluentui/react-icons";
import { useState } from "react";

import { CloudflareSetupDialog } from "../components/CloudflareSetupDialog";
import { DestinationForm } from "../components/DestinationForm";
import { ProviderPickerDialog } from "../components/ProviderPicker";
import { ImportDestinationDialog } from "../components/TransferDialogs";
import { api, type DestinationConfig, type ProviderPreset } from "../lib/api";
import { useI18n } from "../lib/i18n";
import appIcon from "../../src-tauri/icons/128x128.png";
import { isLinux } from "../lib/platform";

export default function Onboarding() {
  const { t } = useI18n();
  const [showForm, setShowForm] = useState(false);
  const [showImport, setShowImport] = useState(false);
  const [showPicker, setShowPicker] = useState(false);
  const [showGuide, setShowGuide] = useState(false);
  const [picked, setPicked] = useState<ProviderPreset | null>(null);
  /** An imported destination opened with "Edit"; it's already saved, so
   * closing the form either way finishes onboarding. */
  const [imported, setImported] = useState<DestinationConfig | null>(null);

  return (
    <div className="onboarding">
      <img src={appIcon} alt="" width={72} height={72} draggable={false} />
      <Text as="h1" size={700} weight="bold" align="center">
        {t("Your files. Your storage.")}
      </Text>
      <Text align="center" className="secondary">
        {t("Upload files to your own storage, then instantly copy a shareable URL.")}
      </Text>
      <Text size={200} className="tertiary" align="center">
        {t("No account. No proprietary cloud. Your files stay yours.")}
      </Text>
      <div className="onboarding-actions">
        <Button appearance="primary" size="large" onClick={() => setShowPicker(true)}>
          {t("Connect Storage")}
        </Button>
        <Button size="large" icon={<QrCodeRegular />} onClick={() => setShowImport(true)}>
          {t("Import from Another Device")}
        </Button>
      </div>
      <Text size={200} align="center">
        <span className="secondary">{t("No bucket yet?")}</span> <Link onClick={() => setShowGuide(true)}>{t("Create one step by step")}</Link>
      </Text>
      <Text size={200} className="secondary onboarding-tray-hint" align="center">
        {isLinux
          ? t("Aktar lives in the system tray, in the top bar or the panel. On GNOME, tray icons need the AppIndicator extension (Ubuntu has it built in).")
          : t("Aktar lives in the notification area, next to the clock. If you don’t see its icon, click the arrow there and drag Aktar onto the taskbar.")}
      </Text>

      <DestinationForm
        open={showForm}
        existing={imported}
        initialPreset={picked}
        onCancel={() => {
          setShowForm(false);
          if (imported) api.finishOnboarding();
        }}
        onSaved={() => {
          setShowForm(false);
          // Show where Aktar lives from now on. Rust closes this window
          // first, so focus moving on doesn't close the panel right away.
          api.finishOnboarding();
        }}
      />
      <ProviderPickerDialog
        open={showPicker}
        onCancel={() => setShowPicker(false)}
        onPick={(pick) => {
          setShowPicker(false);
          if (pick.kind === "preset") {
            setImported(null);
            setPicked(pick.preset);
            setShowForm(true);
          } else if (pick.kind === "quickR2") {
            setShowGuide(true);
          }
        }}
      />
      <CloudflareSetupDialog
        open={showGuide}
        onClose={() => setShowGuide(false)}
        onDone={() => api.finishOnboarding()}
        onEdit={(destination) => {
          setShowGuide(false);
          setImported(destination);
          setShowForm(true);
        }}
      />
      <ImportDestinationDialog
        open={showImport}
        onClose={() => setShowImport(false)}
        onDone={() => api.finishOnboarding()}
        onEdit={(destination) => {
          setShowImport(false);
          setPicked(null);
          setImported(destination);
          setShowForm(true);
        }}
      />
    </div>
  );
}
