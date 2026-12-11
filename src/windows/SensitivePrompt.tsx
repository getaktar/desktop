// "Check for sensitive info before uploading" (the Mac repo's
// docs/capture-editor.md, "Sensitive info"; src-tauri/src/sensitive): the
// upload waits here until a button is picked. Closing the window cancels.
// Images: Blur and Upload, Review in Editor, Upload As Is, Cancel. Text:
// Mask and Upload, Upload As Is, Cancel. PDFs, ZIPs and folders
// (docs/checks-and-extras.md, part 1): Upload As Is, Cancel, and for a
// folder Leave Out These Files.

import { Button, Text } from "@fluentui/react-components";
import { ShieldErrorRegular } from "@fluentui/react-icons";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

import { imageUrl, routeParams } from "../lib/captures";
import { useI18n } from "../lib/i18n";

interface FoundItem {
  label: string;
  excerpt: string;
}

interface SensitiveRequest {
  filename: string;
  message: string;
  image: boolean;
  /** A PDF, ZIP or folder: nothing to blur or mask. */
  file: boolean;
  /** A folder Aktar zips: Leave Out These Files. */
  leaveOut: boolean;
  items: FoundItem[];
  /** Fractions of the image: x, y, width, height. */
  boxes: [number, number, number, number][];
}

type Choice = "blur" | "review" | "mask" | "asIs" | "cancel" | "leaveOut";

export const sensitiveApi = {
  request: (id: string) => invoke<SensitiveRequest | null>("sensitive_request", { id }),
  preview: (id: string) => invoke<ArrayBuffer>("sensitive_preview", { id }),
  resolve: (id: string, choice: Choice) => invoke<void>("sensitive_resolve", { id, choice }),
};

export default function SensitivePrompt() {
  const { t } = useI18n();
  const id = routeParams().get("id") ?? "";
  const [request, setRequest] = useState<SensitiveRequest | null>(null);
  const [preview, setPreview] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let url: string | null = null;
    sensitiveApi.request(id).then((loaded) => {
      if (!loaded) {
        window.close();
        return;
      }
      setRequest(loaded);
      if (loaded.image) {
        sensitiveApi
          .preview(id)
          .then((bytes) => {
            url = imageUrl(bytes);
            setPreview(url);
          })
          .catch(() => {});
      }
    });
    return () => {
      if (url) URL.revokeObjectURL(url);
    };
  }, [id]);

  const choose = (choice: Choice) => {
    if (busy) return;
    setBusy(true);
    sensitiveApi.resolve(id, choice);
  };

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") choose("cancel");
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  if (!request) return null;
  return (
    <div className="sensitive">
      <div className="sensitive-head">
        <ShieldErrorRegular fontSize={32} className="sensitive-icon" />
        <div>
          <Text as="h1" weight="semibold" size={400} block>
            {request.message}
          </Text>
          <Text size={200} className="secondary break" block>
            {request.filename}
          </Text>
        </div>
      </div>
      {request.image && preview && (
        <div className="sensitive-preview">
          <div className="sensitive-image">
            <img src={preview} alt="" />
            {request.boxes.map(([x, y, width, height], index) => (
              <span key={index} style={{ left: `${x * 100}%`, top: `${y * 100}%`, width: `${width * 100}%`, height: `${height * 100}%` }} />
            ))}
          </div>
        </div>
      )}
      <ul className="sensitive-items">
        {request.items.map((item, index) => (
          <li key={index}>
            <Text size={200} weight="semibold">
              {item.label}
            </Text>{" "}
            <code>{item.excerpt}</code>
          </li>
        ))}
      </ul>
      <Text size={200} className="secondary" block>
        {request.image
          ? t("Blur and Upload pixelates what was found and keeps the blur as layers you can change in the editor.")
          : request.leaveOut
            ? t("Leave Out These Files makes the ZIP without them.")
            : request.file
              ? t("Check the file before you share it: Aktar can’t hide what’s inside a PDF or a ZIP.")
              : t("Mask and Upload keeps the first 4 characters of each and replaces the rest with dots.")}
      </Text>
      <div className="sensitive-buttons">
        {request.image ? (
          <>
            <Button appearance="primary" disabled={busy} onClick={() => choose("blur")}>
              {t("Blur and Upload")}
            </Button>
            <Button disabled={busy} onClick={() => choose("review")}>
              {t("Review in Editor")}
            </Button>
          </>
        ) : request.leaveOut ? (
          <Button appearance="primary" disabled={busy} onClick={() => choose("leaveOut")}>
            {t("Leave Out These Files")}
          </Button>
        ) : request.file ? null : (
          <Button appearance="primary" disabled={busy} onClick={() => choose("mask")}>
            {t("Mask and Upload")}
          </Button>
        )}
        <Button disabled={busy} onClick={() => choose("asIs")}>
          {t("Upload As Is")}
        </Button>
        <span className="spacer" />
        <Button appearance="subtle" disabled={busy} onClick={() => choose("cancel")}>
          {t("Cancel")}
        </Button>
      </div>
    </div>
  );
}
