import file from "../../docs/s3-providers.json";
import type { DestinationConfig } from "./api";

/** S3-compatible services offered under Other S3-Compatible: the Mac app's
 * docs/s3-providers.json, copied to docs/ (a Rust test keeps the copies the
 * same). Picking one fills in the endpoint, region, addressing and public
 * URL; the destination stays customS3 with `s3Provider` set. */
export interface S3ProviderPreset {
  id: string;
  name: string;
  /** May contain {region}. */
  endpoint: string;
  regions: string[];
  defaultRegion: string;
  pathStyle: boolean;
  /** May contain {bucket} and {region}; null without public buckets. */
  publicURL: string | null;
  lifecycle: boolean;
  publicBuckets: "yes" | "limited" | "no";
  docs: string;
}

export const s3Providers = file.providers as S3ProviderPreset[];

export function findS3Provider(id: string | null | undefined): S3ProviderPreset | undefined {
  return id ? s3Providers.find((provider) => provider.id === id) : undefined;
}

export function providerEndpoint(provider: S3ProviderPreset, region: string) {
  return provider.endpoint.replaceAll("{region}", region);
}

/** Undefined without a public URL or a bucket name yet. */
export function providerPublicURL(provider: S3ProviderPreset, bucket: string, region: string) {
  const name = bucket.trim();
  if (!provider.publicURL || !name) return undefined;
  return provider.publicURL.replaceAll("{bucket}", name).replaceAll("{region}", region);
}

/** The service picked for an Other S3-Compatible destination. */
export function destinationS3Provider(destination: Pick<DestinationConfig, "preset" | "s3Provider">) {
  return destination.preset === "customS3" ? findS3Provider(destination.s3Provider) : undefined;
}
