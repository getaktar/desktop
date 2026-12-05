import { Button, Field, Input, Select, Switch, Text } from "@fluentui/react-components";
import { AddRegular, DismissRegular } from "@fluentui/react-icons";

import type { HttpField, HttpUploader } from "../lib/api";
import { useI18n } from "../lib/i18n";

/** The methods a custom uploader sends with, and deletes with (the Rust
 * side's `METHODS` and `DELETE_METHODS`). */
const methods = ["POST", "PUT", "PATCH"];
const deleteMethods = ["GET", "POST", "DELETE"];

interface Props {
  uploader: HttpUploader;
  onChange: (uploader: HttpUploader) => void;
  endpoint: string;
  onEndpointChange: (endpoint: string) => void;
  token: string;
  onTokenChange: (token: string) => void;
  /** A saved destination keeps its token while the field is left empty. */
  hasSavedToken: boolean;
  /** Why it can't be saved yet (`custom_uploader_problem`), or null. */
  problem: string | null;
}

/** The request and answer of a custom uploader, in the destination form
 * (the Mac repo's docs/custom-uploaders.md, "The form"). */
export function CustomUploaderFormSection({ uploader, onChange, endpoint, onEndpointChange, token, onTokenChange, hasSavedToken, problem }: Props) {
  const { t } = useI18n();
  const change = (patch: Partial<HttpUploader>) => onChange({ ...uploader, ...patch });
  const usesHTTP = endpoint.trim().toLowerCase().startsWith("http://");
  const optional = (value: string) => (value === "" ? null : value);

  return (
    <>
      <Text weight="semibold" className="form-heading">
        {t("Request")}
      </Text>
      <div className="form-group">
        <Field label={t("Request URL")} required>
          <Input value={endpoint} placeholder="https://files.example.com/api/upload" spellCheck={false} onChange={(_, data) => onEndpointChange(data.value)} />
        </Field>
        <Field label={t("Method")}>
          <Select value={uploader.method} onChange={(_, data) => change({ method: data.value })}>
            {(methods.includes(uploader.method) ? methods : [uploader.method, ...methods]).map((method) => (
              <option key={method} value={method}>
                {method}
              </option>
            ))}
          </Select>
        </Field>
        <Field label={t("Body")}>
          <Select value={uploader.body} onChange={(_, data) => change({ body: data.value === "binary" ? "binary" : "multipart" })}>
            <option value="multipart">{t("Multipart Form")}</option>
            <option value="binary">{t("File Only (Binary)")}</option>
          </Select>
        </Field>
        {uploader.body === "multipart" && (
          <Field label={t("File Field")}>
            <Input value={uploader.fileField} placeholder="file" spellCheck={false} onChange={(_, data) => change({ fileField: data.value })} />
          </Field>
        )}
        <Field label={t("Token")}>
          <Input
            type="password"
            value={token}
            placeholder={hasSavedToken ? t("Unchanged") : t("Optional")}
            autoComplete="off"
            onChange={(_, data) => onTokenChange(data.value)}
          />
        </Field>
        {usesHTTP && <Switch label={t("Allow Insecure HTTP")} checked={uploader.insecureHTTP} onChange={(_, data) => change({ insecureHTTP: data.checked })} />}
        {usesHTTP && uploader.insecureHTTP && (
          <Text size={200} className="text-error">
            {t("Files and the token go over the network unencrypted.")}
          </Text>
        )}
        <Text size={200} className="secondary">
          {t(
            "Write {token} where the token goes, for example Bearer {token} in an Authorization header. {filename}, {basename}, {ext} and {mime} are the file being sent.",
          )}
        </Text>
      </div>

      <FieldTable title={t("Headers")} fields={uploader.headers} onChange={(headers) => change({ headers })} />
      <FieldTable title={t("Query")} fields={uploader.query} onChange={(query) => change({ query })} />
      {uploader.body === "multipart" && <FieldTable title={t("Form Fields")} fields={uploader.formFields} onChange={(formFields) => change({ formFields })} />}

      <Text weight="semibold" className="form-heading">
        {t("Answer")}
      </Text>
      <div className="form-group">
        <Field label={t("Link")}>
          <Input value={uploader.url} placeholder="{json:url}" spellCheck={false} onChange={(_, data) => change({ url: data.value })} />
        </Field>
        <Field label={t("Thumbnail Link")}>
          <Input
            value={uploader.thumbnailURL ?? ""}
            placeholder={t("Optional")}
            spellCheck={false}
            onChange={(_, data) => change({ thumbnailURL: optional(data.value) })}
          />
        </Field>
        <Field label={t("Deletion Link")}>
          <Input
            value={uploader.deletionURL ?? ""}
            placeholder={t("Optional")}
            spellCheck={false}
            onChange={(_, data) => change({ deletionURL: optional(data.value) })}
          />
        </Field>
        {(uploader.deletionURL ?? "") !== "" && (
          <Field label={t("Deletion Method")}>
            <Select value={uploader.deleteMethod} onChange={(_, data) => change({ deleteMethod: data.value })}>
              {deleteMethods.map((method) => (
                <option key={method} value={method}>
                  {method}
                </option>
              ))}
            </Select>
          </Field>
        )}
        <Field label={t("Error Message")}>
          <Input
            value={uploader.errorMessage ?? ""}
            placeholder={t("Optional")}
            spellCheck={false}
            onChange={(_, data) => change({ errorMessage: optional(data.value) })}
          />
        </Field>
        {problem && (
          <Text size={200} className="text-error">
            {problem}
          </Text>
        )}
        <Text size={200} className="secondary">
          {t(
            "Read from the server’s answer, as in ShareX: {json:path}, {xml:path}, {regex:pattern|group}, {header:name}, {response} (the whole answer), {responseurl}. An empty Link uses the whole answer. Without a deletion link, files can’t be deleted from Aktar.",
          )}
        </Text>
      </div>
    </>
  );
}

/** Names and values in order, with add and remove buttons. */
function FieldTable({ title, fields, onChange }: { title: string; fields: HttpField[]; onChange: (fields: HttpField[]) => void }) {
  const { t } = useI18n();
  const update = (index: number, patch: Partial<HttpField>) => onChange(fields.map((field, at) => (at === index ? { ...field, ...patch } : field)));
  return (
    <>
      <Text weight="semibold" className="form-heading">
        {title}
      </Text>
      <div className="form-group">
        {fields.map((field, index) => (
          <div key={index} className="inline-row">
            <Input
              className="grow"
              aria-label={t("Name")}
              placeholder={t("Name")}
              value={field.name}
              spellCheck={false}
              onChange={(_, data) => update(index, { name: data.value })}
            />
            <Input
              className="grow"
              aria-label={t("Value")}
              placeholder={t("Value")}
              value={field.value}
              spellCheck={false}
              onChange={(_, data) => update(index, { value: data.value })}
            />
            <Button
              appearance="subtle"
              icon={<DismissRegular />}
              aria-label={t("Remove")}
              title={t("Remove")}
              onClick={() => onChange(fields.filter((_, at) => at !== index))}
            />
          </div>
        ))}
        <div>
          <Button size="small" icon={<AddRegular />} onClick={() => onChange([...fields, { name: "", value: "" }])}>
            {t("Add")}
          </Button>
        </div>
      </div>
    </>
  );
}
