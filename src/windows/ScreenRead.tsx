// The result card of Copy Text from Screen and Read QR Code
// (src-tauri/src/screen_read.rs): in the bottom-right corner, in place of
// the notification and the dialog. Text is on the clipboard already; the
// switch copies it again as plain text, Markdown or JSON. Codes wait for
// Copy, Open Link, Close or Esc.

import { Button, Tab, TabList, Text, Tooltip } from "@fluentui/react-components";
import { CheckmarkRegular, CopyRegular, DismissRegular, OpenRegular, QrCodeRegular, ScanTextRegular, SearchInfoRegular } from "@fluentui/react-icons";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { useI18n } from "../lib/i18n";

type Format = "plain" | "markdown" | "json";

type Result =
  | { kind: "text"; lines: number; format: Format; formats: Record<Format, string | null> }
  | { kind: "qr"; codes: string[]; link: string | null; host: string | null }
  | { kind: "nothing"; title: string; hint: string };

const HIDE_AFTER = 8000;

const screenRead = {
  current: () => invoke<Result | null>("screen_read_current"),
  copy: (format: Format | null) => invoke<boolean>("screen_read_copy", { format }),
  openLink: () => invoke<void>("screen_read_open_link"),
  close: () => invoke<void>("screen_read_close"),
  place: (height: number) => invoke<void>("screen_read_place", { height }),
};

export default function ScreenRead() {
  const { t } = useI18n();
  const [result, setResult] = useState<Result | null>(null);
  const [copied, setCopied] = useState(false);
  const [hovered, setHovered] = useState(false);
  const card = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const load = () =>
      screenRead.current().then((next) => {
        setResult(next);
        setCopied(false);
      });
    void load();
    const unlisten = listen("screen-read-changed", () => void load());
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") void screenRead.close();
    };
    window.addEventListener("keydown", onKey);
    return () => {
      unlisten.then((stop) => stop());
      window.removeEventListener("keydown", onKey);
    };
  }, []);

  // The window takes the card's height.
  useLayoutEffect(() => {
    const element = card.current;
    if (!element || !result) return;
    const measure = () => void screenRead.place(Math.ceil(element.getBoundingClientRect().height) + 12);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [result]);

  // Text goes after a while, unless the pointer is on it.
  useEffect(() => {
    if (result?.kind !== "text" || hovered) return;
    const timer = window.setTimeout(() => void screenRead.close(), HIDE_AFTER);
    return () => window.clearTimeout(timer);
  }, [result, hovered]);

  if (!result) return null;
  const nothing = result.kind === "nothing";
  const title = result.kind === "text" ? t("Text copied") : result.kind === "qr" ? (result.codes.length === 1 ? t("QR code") : t("{0} QR codes", result.codes.length)) : result.title;
  const subtitle =
    result.kind === "text"
      ? result.lines === 1
        ? t("1 line from the screen is on the clipboard.")
        : t("{0} lines from the screen are on the clipboard.", result.lines)
      : result.kind === "qr"
        ? result.host
        : result.hint;
  const preview = result.kind === "text" ? (result.formats[result.format] ?? "") : result.kind === "qr" ? result.codes.join("\n") : "";
  const pickFormat = (format: Format) => {
    if (result.kind !== "text") return;
    void screenRead.copy(format).then((done) => {
      if (done) {
        setResult({ ...result, format });
        setCopied(true);
      }
    });
  };

  return (
    <div className="screen-read" onPointerEnter={() => setHovered(true)} onPointerLeave={() => setHovered(false)}>
      <div ref={card} className="screen-read-card" role="dialog" aria-label={title}>
        <div className="screen-read-header">
          <span className={`screen-read-icon${nothing ? " screen-read-icon-warning" : ""}`}>
            {result.kind === "text" ? <ScanTextRegular /> : result.kind === "qr" ? <QrCodeRegular /> : <SearchInfoRegular />}
          </span>
          <span className="screen-read-titles">
            <Text weight="semibold" block>
              {title}
            </Text>
            {subtitle && (
              <Text size={200} className="secondary" block>
                {subtitle}
              </Text>
            )}
          </span>
          <Tooltip content={t("Close")} relationship="label">
            <Button appearance="subtle" size="small" icon={<DismissRegular />} onClick={() => void screenRead.close()} />
          </Tooltip>
        </div>
        {preview && <pre className="screen-read-preview selectable">{preview}</pre>}
        {result.kind === "text" && (
          <div className="screen-read-footer">
            <TabList size="small" className="segmented" aria-label={t("Copy text as")} selectedValue={result.format} onTabSelect={(_, data) => pickFormat(data.value as Format)}>
              <Tab value="plain" disabled={!result.formats.plain}>
                {t("Plain Text")}
              </Tab>
              <Tab value="markdown" disabled={!result.formats.markdown}>
                {t("Markdown")}
              </Tab>
              <Tab value="json" disabled={!result.formats.json}>
                {t("JSON")}
              </Tab>
            </TabList>
            <span className="spacer" />
            <Button size="small" icon={copied ? <CheckmarkRegular /> : <CopyRegular />} onClick={() => pickFormat(result.format)}>
              {copied ? t("Copied") : t("Copy")}
            </Button>
          </div>
        )}
        {result.kind === "qr" && (
          <div className="screen-read-footer">
            <span className="spacer" />
            <Button
              appearance={result.link ? "secondary" : "primary"}
              icon={<CopyRegular />}
              onClick={() => void screenRead.copy(null).then(() => screenRead.close())}
            >
              {t("Copy")}
            </Button>
            {result.link && (
              <Button appearance="primary" icon={<OpenRegular />} onClick={() => void screenRead.openLink()}>
                {t("Open Link")}
              </Button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
