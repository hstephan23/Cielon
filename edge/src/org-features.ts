import type { Verified } from "./auth";
import type { Env } from "./env";
import { json } from "./http";

export type OrgFeatureName = "multiplayer" | "driving" | "orgCloud" | "orgCatalog";

export interface OrgFeatures {
  readonly multiplayer: boolean;
  readonly driving: boolean;
  readonly orgCloud: boolean;
  readonly orgCatalog: boolean;
}

export type OrgFeaturesEnv = Partial<
  Pick<
    Env,
    | "AUTH_MODE"
    | "ORG_MULTIPLAYER_ACCESS"
    | "ORG_DRIVING_ACCESS"
    | "ORG_CLOUD_ACCESS"
    | "ORG_CATALOG_ACCESS"
  >
>;

export type OrgFeatureTarget = Pick<Verified, "userId"> & {
  readonly orgId?: string | null;
};

const DISABLED_LITERALS = new Set(["none", "off", "false", "0"]);

export const featureEnabled = (
  rawValue: string | undefined,
  env: Pick<OrgFeaturesEnv, "AUTH_MODE">,
  target: OrgFeatureTarget
): boolean => {
  const access = rawValue?.trim();
  if (!access) return env.AUTH_MODE === "dev";
  const lower = access.toLowerCase();
  if (DISABLED_LITERALS.has(lower)) return false;
  if (lower === "everyone") return true;
  const listed = new Set(access.split(/[\s,]+/).filter(Boolean));
  if (listed.has(target.userId)) return true;
  return Boolean(target.orgId && listed.has(target.orgId));
};

export const orgFeatures = (env: OrgFeaturesEnv, target: OrgFeatureTarget): OrgFeatures => {
  const multiplayer = featureEnabled(env.ORG_MULTIPLAYER_ACCESS, env, target);
  const driving = multiplayer && featureEnabled(env.ORG_DRIVING_ACCESS, env, target);
  const orgCloud = featureEnabled(env.ORG_CLOUD_ACCESS, env, target);
  const orgCatalog = featureEnabled(env.ORG_CATALOG_ACCESS, env, target);
  return { multiplayer, driving, orgCloud, orgCatalog };
};

export const parseOrgFeaturesHeader = (raw: string | null): OrgFeatures | null => {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (
      typeof parsed === "object" &&
      parsed !== null &&
      typeof (parsed as OrgFeatures).multiplayer === "boolean" &&
      typeof (parsed as OrgFeatures).driving === "boolean" &&
      typeof (parsed as OrgFeatures).orgCloud === "boolean" &&
      typeof (parsed as OrgFeatures).orgCatalog === "boolean"
    ) {
      const f = parsed as OrgFeatures;
      return {
        multiplayer: f.multiplayer,
        driving: f.multiplayer && f.driving,
        orgCloud: f.orgCloud,
        orgCatalog: f.orgCatalog
      };
    }
  } catch {
    return null;
  }
  return null;
};

export const intersectOrgFeatures = (a: OrgFeatures, b: OrgFeatures): OrgFeatures => {
  const multiplayer = a.multiplayer && b.multiplayer;
  return {
    multiplayer,
    driving: multiplayer && a.driving && b.driving,
    orgCloud: a.orgCloud && b.orgCloud,
    orgCatalog: a.orgCatalog && b.orgCatalog
  };
};

export const hasExplicitOrgFeatureConfig = (env: OrgFeaturesEnv): boolean =>
  env.AUTH_MODE !== undefined ||
  env.ORG_MULTIPLAYER_ACCESS !== undefined ||
  env.ORG_DRIVING_ACCESS !== undefined ||
  env.ORG_CLOUD_ACCESS !== undefined ||
  env.ORG_CATALOG_ACCESS !== undefined;

export const featureDisabledResponse = (feature: OrgFeatureName): Response =>
  json({ error: "feature_disabled", feature }, 403);
