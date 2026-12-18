import type { Env } from "../env";

export const VALID_DO_LOCATION_HINTS = [
  "wnam",
  "enam",
  "sam",
  "weur",
  "eeur",
  "apac",
  "oc",
  "afr",
  "me"
] as const;

export type CloudLocationHint = (typeof VALID_DO_LOCATION_HINTS)[number];

const VALID_SET: ReadonlySet<string> = new Set(VALID_DO_LOCATION_HINTS);

/** Derive the nearest Cloudflare Durable Object locationHint for a GCE zone so
 *  CloudAccount, DeviceRoom, ChatRoom, and CloudPool DOs sit close to the VMs. */
export const gcpZoneToLocationHint = (zone: string | undefined): CloudLocationHint | undefined => {
  const z = zone?.trim().toLowerCase();
  if (!z) return undefined;
  if (z.startsWith("us-west") || z.startsWith("northamerica-northwest")) return "wnam";
  if (z.startsWith("us-east") || z.startsWith("us-central") || z.startsWith("us-south") || z.startsWith("northamerica-northeast")) {
    return "enam";
  }
  if (z.startsWith("southamerica-")) return "sam";
  if (z.startsWith("europe-west") || z.startsWith("europe-southwest") || z.startsWith("europe-north")) return "weur";
  if (z.startsWith("europe-central")) return "eeur";
  if (z.startsWith("asia-")) return "apac";
  if (z.startsWith("australia-")) return "oc";
  if (z.startsWith("africa-")) return "afr";
  if (z.startsWith("me-")) return "me";
  return undefined;
};

export type CloudLocationEnv = Pick<Env, "CLOUD_DO_LOCATION_HINT" | "GCP_ZONE" | "SANDBOX_PROVIDER">;

/** Resolve the Durable Object locationHint for Cloud-owned DOs:
 *  explicit `CLOUD_DO_LOCATION_HINT` wins; otherwise auto-derived from `GCP_ZONE`
 *  when `SANDBOX_PROVIDER` is `"gcp"` or `"gcp-microvm"`. */
export const resolveCloudLocationHint = (env: CloudLocationEnv): CloudLocationHint | undefined => {
  const explicit = env.CLOUD_DO_LOCATION_HINT?.trim().toLowerCase();
  if (explicit && VALID_SET.has(explicit)) return explicit as CloudLocationHint;
  const provider = env.SANDBOX_PROVIDER?.trim() || "";
  if (provider === "gcp" || provider === "gcp-microvm") {
    return gcpZoneToLocationHint(env.GCP_ZONE);
  }
  return undefined;
};

export const getNamedStub = <T extends Rpc.DurableObjectBranded | undefined>(
  ns: DurableObjectNamespace<T>,
  name: string,
  locationHint?: CloudLocationHint
): DurableObjectStub<T> => {
  const id = ns.idFromName(name);
  return locationHint ? ns.get(id, { locationHint }) : ns.get(id);
};
