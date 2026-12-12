// Small pieces of the Library (the Mac repo's docs/library.md, part 1 and
// 2): the star and note glyphs, tag chips, the filter chip, the detail
// pane's star, note, tags and collections, and the search help.

import {
  Button,
  Input,
  Menu,
  MenuItem,
  MenuList,
  MenuPopover,
  MenuTrigger,
  Popover,
  PopoverSurface,
  PopoverTrigger,
  Text,
  Textarea,
} from "@fluentui/react-components";
import { AddRegular, DismissRegular, NoteRegular, QuestionCircleRegular, SearchRegular, StarFilled, StarRegular } from "@fluentui/react-icons";
import { useEffect, useMemo, useRef, useState } from "react";

import { errorMessage, type UploadRecord } from "../../lib/api";
import { useI18n, type Translate } from "../../lib/i18n";
import { foldName, libraryApi, type Group, type Snippet, type TagColor } from "../../lib/library";

/** The CSS color of a tag color, or none. */
export function tagColorValue(color: TagColor | null | undefined) {
  if (!color) return undefined;
  return `var(--tag-${color})`;
}

/** Tag colors named in each language. */
export function tagColorName(color: TagColor, t: Translate) {
  switch (color) {
    case "red":
      return t("Red");
    case "orange":
      return t("Orange");
    case "yellow":
      return t("Yellow");
    case "green":
      return t("Green");
    case "teal":
      return t("Teal");
    case "blue":
      return t("Blue");
    case "purple":
      return t("Purple");
    case "gray":
      return t("Gray");
  }
}

export function StarGlyph() {
  const { t } = useI18n();
  return <StarFilled className="star-glyph" fontSize={14} aria-label={t("Starred")} />;
}

/** A row with a note: its glyph, the first 200 characters on hover. */
export function NoteGlyph({ note }: { note: string }) {
  const preview = note.length > 200 ? `${note.slice(0, 200)}…` : note;
  return (
    <span className="note-glyph" title={preview}>
      <NoteRegular fontSize={14} />
    </span>
  );
}

/** Up to `max` tags as chips, then "+N". */
export function TagChips({ tagIds, tags, max = 3 }: { tagIds: string[]; tags: Group[]; max?: number }) {
  const known = tagIds.map((id) => tags.find((tag) => tag.id === id)).filter((tag): tag is Group => !!tag);
  if (known.length === 0) return null;
  const shown = known.slice(0, max);
  return (
    <span className="tag-chips">
      {shown.map((tag) => (
        <span key={tag.id} className="tag-chip" title={tag.name}>
          {tag.color && <span className="tag-dot" style={{ background: tagColorValue(tag.color) }} />}
          <span className="ellipsis">{tag.name}</span>
        </span>
      ))}
      {known.length > max && <span className="tag-chip tag-more">+{known.length - max}</span>}
    </span>
  );
}

/** "Tag: Bug Report" above the list, with an x that goes back to History. */
export function FilterChip({ label, onClear }: { label: string; onClear: () => void }) {
  const { t } = useI18n();
  return (
    <div className="filter-chip-row">
      <span className="filter-chip">
        <span className="ellipsis">{label}</span>
        <button type="button" className="filter-chip-clear" aria-label={t("Show All Uploads")} title={t("Show All Uploads")} onClick={onClear}>
          <DismissRegular fontSize={12} />
        </button>
      </span>
    </div>
  );
}

/** A matching line of image text, the match in bold. */
export function SnippetLine({ snippet }: { snippet: Snippet }) {
  const characters = [...snippet.text];
  return (
    <Text size={200} className="secondary ellipsis snippet" title={snippet.text}>
      {characters.slice(0, snippet.start).join("")}
      <strong>{characters.slice(snippet.start, snippet.end).join("")}</strong>
      {characters.slice(snippet.end).join("")}
    </Text>
  );
}

/** The detail pane's star button. */
export function StarButton({ record }: { record: UploadRecord }) {
  const { t } = useI18n();
  const starred = !!record.starredAt;
  const label = starred ? t("Unstar") : t("Star");
  return (
    <Button
      appearance="subtle"
      icon={starred ? <StarFilled className="star-glyph" /> : <StarRegular />}
      aria-label={label}
      title={label}
      onClick={() => void libraryApi.setStarred([record.id], !starred)}
    />
  );
}

/** The note: plain text, at most 2,000 characters, saved when the field
 * loses focus or after a second without typing. */
export function NoteEditor({ record }: { record: UploadRecord }) {
  const { t } = useI18n();
  const [value, setValue] = useState(record.note ?? "");
  const [error, setError] = useState<string | null>(null);
  const saved = useRef(record.note ?? "");
  const timer = useRef<number | undefined>(undefined);

  useEffect(() => {
    // Changed elsewhere (the local API, another window) while not typing.
    if ((record.note ?? "") !== saved.current && timer.current === undefined) {
      saved.current = record.note ?? "";
      setValue(saved.current);
    }
  }, [record.note]);

  const save = (text: string) => {
    window.clearTimeout(timer.current);
    timer.current = undefined;
    if (text === saved.current) return;
    saved.current = text;
    libraryApi.setNote(record.id, text).then(
      () => setError(null),
      (failure) => setError(errorMessage(failure)),
    );
  };

  useEffect(() => () => window.clearTimeout(timer.current), []);

  return (
    <section className="detail-section">
      <Text weight="semibold" className="secondary">
        {t("Note")}
      </Text>
      <Textarea
        value={value}
        resize="vertical"
        placeholder={t("Add a note")}
        maxLength={2000}
        onChange={(_, data) => {
          setValue(data.value);
          window.clearTimeout(timer.current);
          timer.current = window.setTimeout(() => save(data.value), 1000);
        }}
        onBlur={() => save(value)}
      />
      {error && (
        <Text size={200} className="text-error">
          {error}
        </Text>
      )}
    </section>
  );
}

/** The tag token field: typing filters existing tags (folded prefix),
 * Return adds the highlighted one or makes a new one. */
export function TagTokenField(props: {
  tags: Group[];
  /** Tags already there (shown as chips with an x); none in the bulk sheet. */
  selected: Group[];
  onAdd: (name: string) => void;
  onRemove?: (tag: Group) => void;
  autoFocus?: boolean;
}) {
  const { t } = useI18n();
  const [text, setText] = useState("");
  const [highlighted, setHighlighted] = useState(0);
  const suggestions = useMemo(() => {
    const folded = foldName(text);
    if (!folded) return [];
    return props.tags.filter((tag) => tag.foldedName.startsWith(folded) && !props.selected.some((chosen) => chosen.id === tag.id)).slice(0, 8);
  }, [text, props.tags, props.selected]);

  const add = (name: string) => {
    const trimmed = name.trim();
    if (!trimmed) return;
    props.onAdd(trimmed);
    setText("");
    setHighlighted(0);
  };

  return (
    <div className="token-field">
      {props.selected.length > 0 && (
        <div className="token-chips">
          {props.selected.map((tag) => (
            <span key={tag.id} className="tag-chip tag-chip-large">
              {tag.color && <span className="tag-dot" style={{ background: tagColorValue(tag.color) }} />}
              <span className="ellipsis">{tag.name}</span>
              {props.onRemove && (
                <button
                  type="button"
                  className="filter-chip-clear"
                  aria-label={t("Remove Tag")}
                  title={t("Remove Tag")}
                  onClick={() => props.onRemove?.(tag)}
                >
                  <DismissRegular fontSize={12} />
                </button>
              )}
            </span>
          ))}
        </div>
      )}
      <Input
        value={text}
        autoFocus={props.autoFocus}
        placeholder={t("Add a tag")}
        maxLength={40}
        onChange={(_, data) => {
          setText(data.value);
          setHighlighted(0);
        }}
        onKeyDown={(event) => {
          if (event.key === "ArrowDown") {
            setHighlighted((current) => Math.min(current + 1, Math.max(suggestions.length - 1, 0)));
            event.preventDefault();
          } else if (event.key === "ArrowUp") {
            setHighlighted((current) => Math.max(current - 1, 0));
            event.preventDefault();
          } else if (event.key === "Enter") {
            event.preventDefault();
            add(suggestions[highlighted]?.name ?? text);
          }
        }}
      />
      {suggestions.length > 0 && (
        <div className="token-suggestions" role="listbox">
          {suggestions.map((tag, index) => (
            <button
              type="button"
              key={tag.id}
              role="option"
              aria-selected={index === highlighted}
              className={`token-suggestion ${index === highlighted ? "token-suggestion-active" : ""}`}
              onMouseDown={(event) => {
                event.preventDefault();
                add(tag.name);
              }}
            >
              {tag.color && <span className="tag-dot" style={{ background: tagColorValue(tag.color) }} />}
              {tag.name}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** The detail pane's tags. */
export function TagsEditor({ record, tags }: { record: UploadRecord; tags: Group[] }) {
  const { t } = useI18n();
  const [error, setError] = useState<string | null>(null);
  const selected = (record.tagIds ?? []).map((id) => tags.find((tag) => tag.id === id)).filter((tag): tag is Group => !!tag);
  return (
    <section className="detail-section">
      <Text weight="semibold" className="secondary">
        {t("Tags")}
      </Text>
      <TagTokenField
        tags={tags}
        selected={selected}
        onAdd={(name) =>
          libraryApi.addTags([name], [record.id]).then(
            (result) => setError(result.skipped.length > 0 ? t("An upload can have at most 20 tags.") : null),
            (failure) => setError(errorMessage(failure)),
          )
        }
        onRemove={(tag) => void libraryApi.removeMembers("tag", tag.id, [record.id])}
      />
      {error && (
        <Text size={200} className="text-error">
          {error}
        </Text>
      )}
    </section>
  );
}

/** The detail pane's collections: chips with an x, and Add to Collection. */
export function CollectionsEditor(props: { record: UploadRecord; collections: Group[]; onNewCollection: () => void }) {
  const { t } = useI18n();
  const inThem = (props.record.collectionIds ?? []).map((id) => props.collections.find((group) => group.id === id)).filter((group): group is Group => !!group);
  const others = props.collections.filter((group) => !inThem.some((chosen) => chosen.id === group.id));
  return (
    <section className="detail-section">
      <Text weight="semibold" className="secondary">
        {t("Collections")}
      </Text>
      <div className="token-chips">
        {inThem.map((collection) => (
          <span key={collection.id} className="tag-chip tag-chip-large">
            <span className="ellipsis">{collection.name}</span>
            <button
              type="button"
              className="filter-chip-clear"
              aria-label={t("Remove from Collection")}
              title={t("Remove from Collection")}
              onClick={() => void libraryApi.removeMembers("collection", collection.id, [props.record.id])}
            >
              <DismissRegular fontSize={12} />
            </button>
          </span>
        ))}
        <Menu>
          <MenuTrigger disableButtonEnhancement>
            <Button size="small" appearance="subtle" icon={<AddRegular />}>
              {t("Add to Collection")}
            </Button>
          </MenuTrigger>
          <MenuPopover>
            <MenuList>
              {others.map((collection) => (
                <MenuItem key={collection.id} onClick={() => void libraryApi.addMembers("collection", collection.id, [props.record.id])}>
                  {collection.name}
                </MenuItem>
              ))}
              <MenuItem onClick={props.onNewCollection}>{t("New Collection…")}</MenuItem>
            </MenuList>
          </MenuPopover>
        </Menu>
      </div>
    </section>
  );
}

/** The `?` in the search field: the search terms (not translated) with
 * what they do, grouped; a filter or date chip adds itself to the search. */
export function SearchHelpButton(props: { onInsert?: (term: string) => void }) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const groups: { title: string; insertable: boolean; rows: [string[], string][] }[] = [
    {
      title: t("Words"),
      insertable: false,
      rows: [
        [["invoice 4471"], t("Words, in any order: names, links, notes, tags, collections and text in images")],
        [["\"build failed\""], t("A phrase, as one piece")],
        [["-word"], t("Leaves out uploads with that word")],
      ],
    },
    {
      title: t("Filters"),
      insertable: true,
      rows: [
        [["tag:bug", "tag:\"bug report\""], t("Has that tag; -tag:bug doesn’t")],
        [["in:design", "in:\"Q4 launch\""], t("In that collection")],
        [["is:starred"], t("Starred")],
        [["has:note"], t("Has a note")],
        [["has:tag", "-has:tag"], t("Has any tag, or none")],
        [["has:text"], t("Text was found in the image")],
        [["type:image"], t("By kind: image, video, audio, pdf, text, archive, other")],
        [["dest:r2", "dest:\"Work S3\""], t("Destination name starts with")],
      ],
    },
    {
      title: t("Dates"),
      insertable: true,
      rows: [
        [["after:2026-11-01"], t("Uploaded on that day or later")],
        [["before:2026-12-01"], t("Uploaded before that day")],
      ],
    },
  ];
  return (
    <Popover withArrow positioning="below-end" open={open} onOpenChange={(_, data) => setOpen(data.open)}>
      <PopoverTrigger disableButtonEnhancement>
        <Button appearance="subtle" size="small" icon={<QuestionCircleRegular />} aria-label={t("Search Help")} title={t("Search Help")} />
      </PopoverTrigger>
      <PopoverSurface className="search-help">
        <div className="search-help-header">
          <span className="search-help-icon">
            <SearchRegular />
          </span>
          <span>
            <Text weight="semibold" block>
              {t("Search")}
            </Text>
            <Text size={200} className="secondary">
              {t("Everything you type is combined: all terms must match.")}
            </Text>
          </span>
        </div>
        {groups.map((group) => (
          <section key={group.title} className="search-help-group">
            <Text size={200} weight="semibold" className="secondary search-help-title">
              {group.title}
            </Text>
            <div className="search-help-card">
              {group.rows.map(([terms, meaning]) => (
                <div key={terms[0]} className="search-help-row">
                  <span className="search-help-terms">
                    {terms.map((term) =>
                      group.insertable && props.onInsert ? (
                        <button
                          type="button"
                          key={term}
                          className="search-chip"
                          title={term}
                          onClick={() => {
                            props.onInsert?.(term);
                            setOpen(false);
                          }}
                        >
                          {term}
                        </button>
                      ) : (
                        <code key={term} className="search-chip">
                          {term}
                        </code>
                      ),
                    )}
                  </span>
                  <Text size={200} className="secondary">
                    {meaning}
                  </Text>
                </div>
              ))}
            </div>
          </section>
        ))}
        {props.onInsert && (
          <Text size={200} className="secondary">
            {t("Click a filter or date to add it to the search.")}
          </Text>
        )}
      </PopoverSurface>
    </Popover>
  );
}
