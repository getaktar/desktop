import { Field, Input, Select, Switch, Text } from "@fluentui/react-components";

import { pageThemePresets, type PageTheme, type PageThemePreset } from "../lib/api";
import { useI18n, type Translate } from "../lib/i18n";

/** The Page Look fields as typed. */
export interface PageLookDraft {
  preset: PageThemePreset | "";
  accent: string;
  name: string;
  logo: string;
  footer: string;
  favicon: string;
  hideBrand: boolean;
}

export const emptyPageLook: PageLookDraft = { preset: "", accent: "", name: "", logo: "", footer: "", favicon: "", hideBrand: false };

/** The page cuts the name and footer at these lengths. */
const maxNameLength = 80;
const maxFooterLength = 200;

export function pageLookDraft(theme: PageTheme | null | undefined): PageLookDraft {
  if (!theme) return emptyPageLook;
  return {
    preset: theme.preset && pageThemePresets.includes(theme.preset) ? theme.preset : "",
    accent: theme.accent ?? "",
    name: theme.name ?? "",
    logo: theme.logo ?? "",
    footer: theme.footer ?? "",
    favicon: theme.favicon ?? "",
    hideBrand: theme.hideBrand === true,
  };
}

/** `#rrggbb` only, as the page takes it. */
export function isAccentColour(value: string) {
  return /^#[0-9a-fA-F]{6}$/.test(value);
}

/** An http or https address with a host. */
export function isWebURL(value: string) {
  try {
    const url = new URL(value);
    return (url.protocol === "https:" || url.protocol === "http:") && url.host !== "";
  } catch {
    return false;
  }
}

/** What stops the save, per field; null where the field is fine. */
export function pageLookProblems(draft: PageLookDraft, t: Translate) {
  const urlProblem = (value: string) => (value.trim() !== "" && !isWebURL(value.trim()) ? t("Use an address that starts with https:// or http://.") : null);
  return {
    accent: draft.accent.trim() !== "" && !isAccentColour(draft.accent.trim()) ? t("Use a colour like #1f6feb.") : null,
    logo: urlProblem(draft.logo),
    favicon: urlProblem(draft.favicon),
  };
}

export function hasPageLookProblem(draft: PageLookDraft, t: Translate) {
  return Object.values(pageLookProblems(draft, t)).some((problem) => problem !== null);
}

/** The destination's `pageTheme`: empty fields left out, null when it's
 * all default. */
export function pageThemeConfig(draft: PageLookDraft): PageTheme | null {
  const text = (value: string) => value.trim() || null;
  const theme: PageTheme = {
    preset: draft.preset || null,
    accent: text(draft.accent)?.toLowerCase() ?? null,
    name: text(draft.name),
    logo: text(draft.logo),
    footer: text(draft.footer),
    favicon: text(draft.favicon),
    hideBrand: draft.hideBrand || null,
  };
  return Object.values(theme).some((value) => value !== null) ? theme : null;
}

function presetLabel(preset: PageThemePreset | "", t: Translate) {
  switch (preset) {
    case "":
      return t("Default");
    case "light":
      return t("Light");
    case "dark":
      return t("Dark");
    case "paper":
      return t("Paper");
    case "mono":
      return t("Mono");
    case "night":
      return t("Night");
    case "ocean":
      return t("Ocean");
  }
}

/** "Page Look" in the destination form (docs/share-pages.md, "Page look
 * per destination"): how share, gallery, text, encrypted and request pages
 * written for the destination look. */
export function PageLookFormSection({ draft, onChange }: { draft: PageLookDraft; onChange: (draft: PageLookDraft) => void }) {
  const { t } = useI18n();
  const problems = pageLookProblems(draft, t);
  const set = (change: Partial<PageLookDraft>) => onChange({ ...draft, ...change });
  return (
    <>
      <Text weight="semibold" className="form-heading">
        {t("Page Look")}
      </Text>
      <div className="form-group">
        <Field label={t("Theme")}>
          <Select value={draft.preset} onChange={(_, data) => set({ preset: data.value as PageThemePreset | "" })}>
            {(["", ...pageThemePresets] as const).map((preset) => (
              <option key={preset} value={preset}>
                {presetLabel(preset, t)}
              </option>
            ))}
          </Select>
        </Field>
        <Field label={t("Accent Colour")} validationMessage={problems.accent ?? undefined}>
          <div className="inline-row">
            <Input
              className="grow"
              value={draft.accent}
              placeholder={t("Optional")}
              spellCheck={false}
              maxLength={7}
              onChange={(_, data) => set({ accent: data.value })}
            />
            <input
              type="color"
              className="accent-swatch"
              aria-label={t("Accent Colour")}
              value={isAccentColour(draft.accent.trim()) ? draft.accent.trim().toLowerCase() : "#1f6feb"}
              onChange={(event) => set({ accent: event.target.value })}
            />
          </div>
        </Field>
        <Field label={t("Name")}>
          <Input value={draft.name} maxLength={maxNameLength} placeholder={t("Optional")} onChange={(_, data) => set({ name: data.value })} />
        </Field>
        <Field label={t("Logo URL")} validationMessage={problems.logo ?? undefined}>
          <Input type="url" value={draft.logo} placeholder="https://" spellCheck={false} onChange={(_, data) => set({ logo: data.value })} />
        </Field>
        <Field label={t("Footer Text")}>
          <Input value={draft.footer} maxLength={maxFooterLength} placeholder={t("Optional")} onChange={(_, data) => set({ footer: data.value })} />
        </Field>
        <Field label={t("Icon URL")} validationMessage={problems.favicon ?? undefined}>
          <Input type="url" value={draft.favicon} placeholder="https://" spellCheck={false} onChange={(_, data) => set({ favicon: data.value })} />
        </Field>
        <Switch label={t("Hide “Shared with Aktar”")} checked={draft.hideBrand} onChange={(_, data) => set({ hideBrand: data.checked })} />
        <Text size={200} className="secondary">
          {t("Every page written for this destination from now on gets this look: share pages, galleries, text, encrypted and request pages. Pages already written keep theirs until they’re written again.")}
        </Text>
      </div>
    </>
  );
}
