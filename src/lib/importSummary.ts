// "Imported 1 file, 0 failed, 3 short links.": the files and short links
// each take their singular or plural form (the app has no plural rules, so
// there's a sentence for each). No imports beyond types, so `pnpm test`
// runs it.

import type { Translate } from "./i18n";

/** `shortLinks` null: a service without short links (chibisafe,
 * XBackBone), whose summary leaves them out. */
export function importSummary(t: Translate, imported: number, failed: number, shortLinks: number | null, number: (value: number) => string = String): string {
  const files = imported === 1 ? "1 file" : "{0} files";
  if (shortLinks === null) return t(`Imported ${files}, {1} failed.`, number(imported), number(failed));
  const links = shortLinks === 1 ? "1 short link" : "{2} short links";
  return t(`Imported ${files}, {1} failed, ${links}.`, number(imported), number(failed), number(shortLinks));
}
