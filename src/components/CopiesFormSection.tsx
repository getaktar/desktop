// The destination form's Copies and Fallback (the Mac repo's
// docs/mirror-destinations.md): "Also Copy To", up to 3 other destinations
// that get a copy of every upload, and "If an Upload Fails, Use".

import { Checkbox, Field, Select, Text } from "@fluentui/react-components";

import type { DestinationConfig } from "../lib/api";
import { useI18n } from "../lib/i18n";

export const MAX_MIRRORS = 3;

/** The destinations this one can copy to or fall back to: the others, and
 * for an encrypted one only those that encrypt too. */
export function copyCandidates(all: DestinationConfig[], ownId: string | null, encrypted: boolean) {
  return all.filter((destination) => destination.id !== ownId && (!encrypted || Boolean(destination.encryption)));
}

/** The mirrors and fallback as they're saved: only candidates, the fallback
 * never also a mirror, at most 3 mirrors. */
export function copiesConfig(mirrors: string[], fallback: string | null, candidates: DestinationConfig[]) {
  const ids = new Set(candidates.map((destination) => destination.id));
  const kept = fallback && ids.has(fallback) ? fallback : null;
  const picked = mirrors.filter((id) => ids.has(id) && id !== kept).slice(0, MAX_MIRRORS);
  return { mirrors: picked.length > 0 ? picked : null, fallback: kept };
}

export function CopiesFormSection(props: {
  candidates: DestinationConfig[];
  /** There are other destinations, but none can hold this one's files. */
  encrypted: boolean;
  hasOthers: boolean;
  mirrors: string[];
  fallback: string | null;
  onMirrorsChange: (mirrors: string[]) => void;
  onFallbackChange: (fallback: string | null) => void;
}) {
  const { t } = useI18n();
  const { candidates, mirrors, fallback } = props;

  return (
    <>
      <Text weight="semibold" className="form-heading">
        {t("Copies and Fallback")}
      </Text>
      <div className="form-group">
        {!props.hasOthers ? (
          <Text size={200} className="secondary">
            {t("Add another destination to keep copies there or to use it when an upload fails.")}
          </Text>
        ) : candidates.length === 0 ? (
          <Text size={200} className="secondary">
            {t("None of your other destinations can hold copies.")}
          </Text>
        ) : (
          <>
            <Field label={t("Also Copy To")}>
              <div className="inline-row wrap">
                {candidates.map((destination) => {
                  const checked = mirrors.includes(destination.id);
                  const isFallback = fallback === destination.id;
                  return (
                    <Checkbox
                      key={destination.id}
                      label={destination.name}
                      checked={checked && !isFallback}
                      disabled={isFallback || (!checked && mirrors.length >= MAX_MIRRORS)}
                      onChange={(_, data) =>
                        props.onMirrorsChange(data.checked ? [...mirrors, destination.id] : mirrors.filter((id) => id !== destination.id))
                      }
                    />
                  );
                })}
              </div>
            </Field>
            <Field label={t("If an Upload Fails, Use")}>
              <Select
                value={fallback ?? ""}
                onChange={(_, data) => {
                  const picked = data.value || null;
                  props.onFallbackChange(picked);
                  // The fallback can't also be a mirror.
                  if (picked && mirrors.includes(picked)) props.onMirrorsChange(mirrors.filter((id) => id !== picked));
                }}
              >
                <option value="">{t("None")}</option>
                {candidates.map((destination) => (
                  <option key={destination.id} value={destination.id}>
                    {destination.name}
                  </option>
                ))}
              </Select>
            </Field>
          </>
        )}
        {props.encrypted && props.hasOthers && (
          <Text size={200} className="secondary">
            {t("Only destinations that encrypt too can hold copies of encrypted files.")}
          </Text>
        )}
        <Text size={200} className="secondary">
          {t(
            "Copies keep the same file in more places. The link you get is always the first destination’s. If an upload fails, the fallback destination takes it and you get its link instead.",
          )}
        </Text>
      </div>
    </>
  );
}
