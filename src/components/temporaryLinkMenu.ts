import { api, canDo, errorMessage, isLimitedKey, temporaryLinkDurations, type DestinationConfig, type UploadRecord } from "../lib/api";
import { temporaryLinkTitle } from "../lib/format";
import type { Translate } from "../lib/i18n";
import type { MenuEntry } from "./Dialogs";

/** "Copy Temporary Link" for an upload in history: a fresh presigned link,
 * which works even when the bucket is private or the one copied at upload
 * time has run out. Nothing for a destination that can't make them
 * (WebDAV) or was removed. */
export function temporaryLinkMenu(
  record: UploadRecord,
  destinations: DestinationConfig[],
  t: Translate,
  onError: (message: string) => void,
  /** The submenu's title: Broken Links says "Copy New Link". */
  title?: string,
  /** With Aktar Edge: Until a Date… asks for the date; `onMade` follows
   * a long link made from the menu. */
  edge?: { onUntilDate?: (record: UploadRecord) => void; onMade?: () => void },
): MenuEntry[] {
  const destination = destinations.find((candidate) => candidate.id === record.destinationId);
  if (destination && !canDo(destination, "temporaryLinks")) return [];
  // A file with a download limit has only its limited link: any other
  // would go around the limit (docs/aktar-edge.md, E2).
  if (isLimitedKey(record.objectKey)) return [];
  // Longer than 7 days through Aktar Edge (docs/aktar-edge.md, E3).
  const long = (days: number) => () => {
    api
      .edgeLongLink(record.id, Math.floor(Date.now() / 1000) + days * 86_400)
      .then((link) => {
        api.copyText(link);
        edge?.onMade?.();
      })
      .catch((error) => onError(errorMessage(error)));
  };
  const onUntilDate = edge?.onUntilDate;
  const edgeItems: MenuEntry[] = destination?.edge
    ? [
        "divider",
        { label: t("Valid for 30 Days"), onClick: long(30) },
        { label: t("Valid for 1 Year"), onClick: long(365) },
        ...(onUntilDate ? [{ label: t("Until a Date…"), onClick: () => onUntilDate(record) }] : []),
      ]
    : [];
  return [
    {
      submenu: title ?? t("Copy Temporary Link"),
      items: [
        ...temporaryLinkDurations.map((seconds) => ({
          label: temporaryLinkTitle(seconds, t),
          onClick: () => {
            api
              .recordTemporaryLink(record.id, seconds)
              .then((link) => api.copyText(link))
              .catch((error) => onError(errorMessage(error)));
          },
        })),
        ...edgeItems,
      ],
    },
  ];
}
