// Library > Galleries (the Mac repo's docs/library.md, 3.4): gallery pages
// made from uploads that already exist, with their menu.

import { Button, Menu, MenuList, MenuPopover, MenuTrigger, Text } from "@fluentui/react-components";
import { ImageMultipleRegular, MoreHorizontalRegular } from "@fluentui/react-icons";
import { useState } from "react";

import { AlertDialog, ConfirmDialog, ContextMenu, MenuEntries, type ContextMenuState, type MenuEntry } from "../../components/Dialogs";
import { EditGalleryDialog } from "../../components/EditGalleryDialog";
import { Thumbnail } from "../../components/FileVisuals";
import { QrCodeDialog } from "../../components/QrCodeDialog";
import { api, errorMessage, type UploadRecord } from "../../lib/api";
import { expiryLabel, formatDateTime } from "../../lib/format";
import { useDestinations, useHistory } from "../../lib/hooks";
import { useI18n } from "../../lib/i18n";
import { libraryApi, type Gallery, type GalleryTarget } from "../../lib/library";

export function GalleriesView({ active, galleries, onSelectUploads }: { active: boolean; galleries: Gallery[]; onSelectUploads: (ids: string[]) => void }) {
  const { t, locale } = useI18n();
  const [records] = useHistory();
  const [destinations] = useDestinations();
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null);
  const [pendingDelete, setPendingDelete] = useState<Gallery | null>(null);
  const [qr, setQr] = useState<UploadRecord | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [editing, setEditing] = useState<GalleryTarget | null>(null);

  const run = (promise: Promise<unknown>) => promise.catch((failure) => setError(errorMessage(failure)));

  const menu = (gallery: Gallery): MenuEntry[] => [
    { label: t("Copy Link"), onClick: () => void run(libraryApi.galleryLink(gallery.id).then((link) => api.copyText(link))) },
    { label: t("Open in Browser"), onClick: () => void run(libraryApi.galleryLink(gallery.id).then((link) => api.openUrl(link))) },
    {
      label: t("Show QR Code"),
      onClick: () =>
        void run(
          libraryApi.galleryLink(gallery.id).then((link) => {
            const first = records.find((record) => record.id === gallery.memberIds[0]);
            if (first) setQr({ ...first, shareUrl: link, shortUrl: null, encrypted: false });
          }),
        ),
    },
    gallery.closed
      ? { label: t("Reopen Link"), onClick: () => void run(libraryApi.setGalleryClosed(gallery.id, false)) }
      : { label: t("Close Link…"), onClick: () => void run(libraryApi.setGalleryClosed(gallery.id, true)) },
    { label: t("Edit Gallery…"), onClick: () => setEditing({ kind: "library", id: gallery.id }) },
    { label: t("Select Uploads"), onClick: () => onSelectUploads(gallery.memberIds) },
    "divider",
    { label: t("Delete Page…"), destructive: true, onClick: () => setPendingDelete(gallery) },
  ];

  return (
    <div className="library-content-and-detail library-single" hidden={!active}>
      <section className="library-list library-list-wide">
        <div className="toolbar">
          <Text weight="semibold" size={400} className="toolbar-title">
            {t("Galleries")}
          </Text>
        </div>
        <div className="list-scroll">
          <div className="list">
            {galleries.length === 0 && (
              <div className="centered message">
                <ImageMultipleRegular fontSize={40} className="secondary" />
                <Text className="secondary">{t("Select uploads and choose Share as Gallery to make one page for them.")}</Text>
              </div>
            )}
            {galleries.map((gallery) => {
              const first = records.find((record) => record.id === gallery.memberIds[0]);
              const host = gallery.destinationName ?? destinations.find((destination) => destination.id === gallery.destinationId)?.name ?? "";
              return (
                <div
                  key={gallery.id}
                  className="row record-row"
                  onDoubleClick={() => void run(libraryApi.galleryLink(gallery.id).then((link) => api.openUrl(link)))}
                  onContextMenu={(event) => {
                    event.preventDefault();
                    setContextMenu({ x: event.clientX, y: event.clientY, items: menu(gallery) });
                  }}
                >
                  {first ? <Thumbnail record={first} size={44} /> : <div className="thumb thumb-icon" style={{ width: 44, height: 44 }} />}
                  <span className="row-text">
                    <Text className="ellipsis">{gallery.title}</Text>
                    <Text size={200} className="secondary ellipsis">
                      {[host, formatDateTime(gallery.createdAt, locale), gallery.closed ? t("Closed") : null, gallery.expiresAt ? expiryLabel(gallery.expiresAt, Date.now(), t) : null]
                        .filter(Boolean)
                        .join(" · ")}
                    </Text>
                  </span>
                  <Menu>
                    <MenuTrigger disableButtonEnhancement>
                      <Button appearance="subtle" icon={<MoreHorizontalRegular />} aria-label={t("More")} />
                    </MenuTrigger>
                    <MenuPopover>
                      <MenuList>
                        <MenuEntries items={menu(gallery)} />
                      </MenuList>
                    </MenuPopover>
                  </Menu>
                </div>
              );
            })}
          </div>
        </div>
      </section>
      <ContextMenu state={contextMenu} onClose={() => setContextMenu(null)} />
      <ConfirmDialog
        open={pendingDelete !== null}
        title={t("Delete this gallery page?")}
        message={t("Its link stops working. The files stay.")}
        confirmLabel={t("Delete Page")}
        destructive
        onCancel={() => setPendingDelete(null)}
        onConfirm={() => {
          const gallery = pendingDelete;
          setPendingDelete(null);
          if (gallery) void run(libraryApi.deleteGallery(gallery.id));
        }}
      />
      <EditGalleryDialog target={editing} onClose={() => setEditing(null)} />
      <QrCodeDialog record={qr} destinations={destinations} onClose={() => setQr(null)} />
      <AlertDialog open={error !== null} title={t("Something went wrong")} message={error ?? ""} onClose={() => setError(null)} />
    </div>
  );
}
