// New Note (docs/share-pages.md in the Mac repo, part 9): the one draft and
// its file's name. The same rules as the Mac app's NoteDraft.swift.

export type NoteFormat = "markdown" | "plain";

export interface NoteDraft {
  name: string;
  text: string;
  format: NoteFormat;
  /** The upload it was shared as. */
  recordId: string | null;
  /** The text as last shared, to tell whether there's something new. */
  sharedText: string | null;
}

export const emptyNote = (format: NoteFormat = "markdown"): NoteDraft => ({ name: "", text: "", format, recordId: null, sharedText: null });

export const noteHasContent = (draft: NoteDraft) => draft.text.trim() !== "";
export const noteHasChanges = (draft: NoteDraft) => noteHasContent(draft) && draft.text !== draft.sharedText;

const maxNameLength = 60;

/** Extensions a text page highlights or shows as text (share_page's `syntax`). */
const textExtensions = new Set(
  (
    "txt log csv tsv swift kt kts java js mjs cjs ts mts cts jsx tsx json py pyw rb go rs c h cpp cc cxx hpp hh hxx cs php sh bash zsh ps1 psm1 " +
    "sql html htm css scss xml plist svg yaml yml toml ini cfg conf md markdown r pl pm lua dart scala sc ex exs dockerfile"
  ).split(" "),
);

/** Without the characters file systems refuse and the marks of Markdown's
 * emphasis and code, on one line, 60 characters at most. */
export function cleanedNoteName(raw: string): string {
  const words = raw
    .replace(/[/\\:*?"<>|`\u0000-\u001f\u007f-\u009f]/g, " ")
    .split(/\s+/)
    .filter(Boolean)
    .join(" ");
  const trim = (text: string) => text.replace(/^[. ]+|[. ]+$/g, "");
  return trim(Array.from(trim(words)).slice(0, maxNameLength).join(""));
}

/** The file's name: the typed one, or the first line's words. A typed text
 * extension stays ("deploy.sh" is shown as shell code); anything else gets
 * the format's. */
export function noteFilename(draft: Pick<NoteDraft, "name" | "text" | "format">): string {
  const typed = cleanedNoteName(draft.name);
  const dot = typed.lastIndexOf(".");
  if (dot > 0 && textExtensions.has(typed.slice(dot + 1).toLowerCase())) return typed;
  const first = () => {
    for (const line of draft.text.split(/\r?\n/)) {
      const name = cleanedNoteName(line.replace(/^\s*(#{1,6}|[-*+>])\s+/, ""));
      if (name) return name;
    }
    return "note";
  };
  return (typed || first()) + (draft.format === "markdown" ? ".md" : ".txt");
}

const storageKey = "aktar-note-draft";

export function loadNote(): NoteDraft {
  try {
    return { ...emptyNote(), ...(JSON.parse(localStorage.getItem(storageKey) ?? "{}") as Partial<NoteDraft>) };
  } catch {
    return emptyNote();
  }
}

export function saveNote(draft: NoteDraft) {
  if (draft.text === "" && draft.name === "" && draft.recordId === null) localStorage.removeItem(storageKey);
  else localStorage.setItem(storageKey, JSON.stringify(draft));
}
