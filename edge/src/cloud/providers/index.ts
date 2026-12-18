import type { Env } from "../../env";
import type { SandboxMachine, SandboxProvider } from "../sandbox-provider";
import { BoatProvider } from "./boat";
import { FakeProvider } from "./fake";
import { DEFAULT_GCP_ZONE, GcpProvider, type GcpSleepMode } from "./gcp";
import { GcpMicrovmProvider } from "./gcp-microvm";

export type ProviderEnv = Pick<
  Env,
  | "SANDBOX_PROVIDER"
  | "BOAT_API_KEY"
  | "BOAT_API_BASE"
  | "GCP_PROJECT_ID"
  | "GCP_ZONE"
  | "GCP_SUBNETWORK"
  | "GCP_IMAGE"
  | "GCP_DISK_TYPE"
  | "GCP_MACHINE_SMALL"
  | "GCP_MACHINE_DEFAULT"
  | "GCP_MACHINE_LARGE"
  | "GCP_MACHINE_XLARGE"
  | "GCP_SLEEP_MODE"
  | "GCP_SERVICE_ACCOUNT_KEY"
  | "GCP_MICROVM_HOST_URL"
  | "GCP_MICROVM_VPC"
  | "GCP_MICROVM_AUTH_SECRET"
>;

export const DEFAULT_PROVIDER = "boat";

let fake: FakeProvider | undefined;
let cachedGcp: { readonly cacheKey: string; readonly provider: GcpProvider } | undefined;
let cachedMicrovm: { readonly cacheKey: string; readonly provider: GcpMicrovmProvider } | undefined;

export const activeProviderName = (env: ProviderEnv): string => env.SANDBOX_PROVIDER?.trim() || DEFAULT_PROVIDER;

const gcpProvider = (env: ProviderEnv): GcpProvider | undefined => {
  const projectId = env.GCP_PROJECT_ID?.trim();
  const subnetwork = env.GCP_SUBNETWORK?.trim();
  const serviceAccountKey = env.GCP_SERVICE_ACCOUNT_KEY?.trim();
  if (!projectId || !subnetwork || !serviceAccountKey) return undefined;
  const zone = env.GCP_ZONE?.trim() || DEFAULT_GCP_ZONE;
  const image = env.GCP_IMAGE?.trim() || undefined;
  const diskType = env.GCP_DISK_TYPE?.trim() || undefined;
  const machineTypes: Partial<Record<SandboxMachine, string>> = {};
  if (env.GCP_MACHINE_SMALL?.trim()) machineTypes.small = env.GCP_MACHINE_SMALL.trim();
  if (env.GCP_MACHINE_DEFAULT?.trim()) machineTypes.default = env.GCP_MACHINE_DEFAULT.trim();
  if (env.GCP_MACHINE_LARGE?.trim()) machineTypes.large = env.GCP_MACHINE_LARGE.trim();
  if (env.GCP_MACHINE_XLARGE?.trim()) machineTypes.xlarge = env.GCP_MACHINE_XLARGE.trim();
  const rawSleepMode = env.GCP_SLEEP_MODE?.trim().toLowerCase();
  const sleepMode: GcpSleepMode | undefined =
    rawSleepMode === "suspend" || rawSleepMode === "stop" ? rawSleepMode : undefined;
  const cacheKey = JSON.stringify([projectId, zone, subnetwork, image, diskType, machineTypes, sleepMode, serviceAccountKey]);
  if (cachedGcp?.cacheKey === cacheKey) return cachedGcp.provider;
  try {
    const provider = new GcpProvider({
      projectId,
      zone,
      subnetwork,
      serviceAccountKey,
      ...(image ? { image } : {}),
      ...(diskType ? { diskType } : {}),
      ...(Object.keys(machineTypes).length > 0 ? { machineTypes } : {}),
      ...(sleepMode ? { sleepMode } : {})
    });
    cachedGcp = { cacheKey, provider };
    return provider;
  } catch (e) {
    console.error("gcp provider misconfigured:", e instanceof Error ? e.message : String(e));
    return undefined;
  }
};

const gcpMicrovmProvider = (env: ProviderEnv): GcpMicrovmProvider | undefined => {
  const vpc = env.GCP_MICROVM_VPC;
  const hostUrl = env.GCP_MICROVM_HOST_URL?.trim() || (vpc ? "http://microvm.internal" : "");
  const authSecret = env.GCP_MICROVM_AUTH_SECRET?.trim();
  if (!hostUrl || !authSecret) return undefined;
  if (vpc) {
    try {
      return new GcpMicrovmProvider({
        hostUrl,
        authSecret,
        fetch: (input, init) => vpc.fetch(input, init)
      });
    } catch (e) {
      console.error("gcp-microvm provider misconfigured:", e instanceof Error ? e.message : String(e));
      return undefined;
    }
  }
  const cacheKey = JSON.stringify([hostUrl, authSecret]);
  if (cachedMicrovm?.cacheKey === cacheKey) return cachedMicrovm.provider;
  try {
    const provider = new GcpMicrovmProvider({ hostUrl, authSecret });
    cachedMicrovm = { cacheKey, provider };
    return provider;
  } catch (e) {
    console.error("gcp-microvm provider misconfigured:", e instanceof Error ? e.message : String(e));
    return undefined;
  }
};

export const sandboxProvider = (env: ProviderEnv, name = activeProviderName(env)): SandboxProvider | undefined => {
  switch (name) {
    case "boat":
      return env.BOAT_API_KEY ? new BoatProvider({ apiKey: env.BOAT_API_KEY, base: env.BOAT_API_BASE }) : undefined;
    case "gcp":
      return gcpProvider(env);
    case "gcp-microvm":
      return gcpMicrovmProvider(env);
    case "fake":
      return activeProviderName(env) === "fake" ? (fake ??= new FakeProvider()) : undefined;
    default:
      return undefined;
  }
};

export const configuredProviders = (env: ProviderEnv): SandboxProvider[] =>
  ["boat", "gcp", "gcp-microvm", "fake"].flatMap((name) => sandboxProvider(env, name) ?? []);
