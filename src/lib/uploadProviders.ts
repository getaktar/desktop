import file from "../../docs/upload-providers.json";
import type { HttpUploader } from "./api";

/** Services that are a custom uploader with a fixed request (the Mac app's
 * docs/upload-providers.json, copied to docs/; a Rust test keeps the copies
 * the same). Picking one fills in the request; the destination stays
 * customHTTP with `uploadProvider` set, and only its token is asked for. */
export interface UploadProviderPreset {
  id: string;
  name: string;
  endpoint: string;
  httpUploader: HttpUploader;
  token: { label: string; required: boolean; help?: string | null };
  /** MIME types it takes ("image/*"); missing or empty takes anything. */
  accepts?: string[] | null;
  maxBytes?: number | null;
  notes?: string[] | null;
  docs?: string | null;
}

export const uploadProviders = (file as unknown as { providers: UploadProviderPreset[] }).providers;

export function findUploadProvider(id: string | null | undefined): UploadProviderPreset | undefined {
  return id ? uploadProviders.find((provider) => provider.id === id) : undefined;
}
