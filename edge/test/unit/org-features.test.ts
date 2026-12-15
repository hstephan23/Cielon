import { describe, expect, it } from "vitest";
import {
  featureDisabledResponse,
  intersectOrgFeatures,
  orgFeatures,
  parseOrgFeaturesHeader
} from "../../src/org-features";

describe("org feature flags", () => {
  const me = { userId: "user_me", orgId: "org_me" };

  it("treats unset or blank env vars as dev-only defaults", () => {
    expect(orgFeatures({ AUTH_MODE: "dev" }, me)).toEqual({
      multiplayer: true,
      driving: true,
      orgCloud: true,
      orgCatalog: true
    });
    expect(
      orgFeatures(
        {
          AUTH_MODE: "workos",
          ORG_MULTIPLAYER_ACCESS: "",
          ORG_DRIVING_ACCESS: "   ",
          ORG_CLOUD_ACCESS: undefined,
          ORG_CATALOG_ACCESS: ""
        },
        me
      )
    ).toEqual({
      multiplayer: false,
      driving: false,
      orgCloud: false,
      orgCatalog: false
    });
  });

  it("respects explicit killswitches case-insensitively even in AUTH_MODE=dev", () => {
    for (const flag of ["none", "NONE", "off", "Off", "false", "FALSE", "0"]) {
      expect(
        orgFeatures(
          {
            AUTH_MODE: "dev",
            ORG_MULTIPLAYER_ACCESS: flag,
            ORG_CLOUD_ACCESS: flag,
            ORG_CATALOG_ACCESS: flag
          },
          me
        )
      ).toEqual({
        multiplayer: false,
        driving: false,
        orgCloud: false,
        orgCatalog: false
      });
    }
  });

  it("supports everyone and comma/space-separated WorkOS org and user allowlists", () => {
    expect(
      orgFeatures(
        {
          AUTH_MODE: "workos",
          ORG_MULTIPLAYER_ACCESS: "EVERYONE",
          ORG_DRIVING_ACCESS: "user_other, org_me",
          ORG_CLOUD_ACCESS: "user_a user_me",
          ORG_CATALOG_ACCESS: "org_other,user_other"
        },
        me
      )
    ).toEqual({
      multiplayer: true,
      driving: true,
      orgCloud: true,
      orgCatalog: false
    });

    expect(
      orgFeatures(
        {
          AUTH_MODE: "workos",
          ORG_MULTIPLAYER_ACCESS: "user_other",
          ORG_DRIVING_ACCESS: "user_me",
          ORG_CLOUD_ACCESS: "org_other",
          ORG_CATALOG_ACCESS: "org_other"
        },
        { userId: "user_me" }
      )
    ).toEqual({
      multiplayer: false,
      driving: false,
      orgCloud: false,
      orgCatalog: false
    });
  });

  it("forces driving off whenever multiplayer is off", () => {
    expect(
      orgFeatures(
        {
          AUTH_MODE: "workos",
          ORG_MULTIPLAYER_ACCESS: "none",
          ORG_DRIVING_ACCESS: "everyone"
        },
        me
      )
    ).toEqual({
      multiplayer: false,
      driving: false,
      orgCloud: false,
      orgCatalog: false
    });
  });

  it("parses, intersects, and formats feature_disabled responses", async () => {
    expect(parseOrgFeaturesHeader("bad-json")).toBeNull();
    const parsed = parseOrgFeaturesHeader(
      JSON.stringify({ multiplayer: false, driving: true, orgCloud: true, orgCatalog: true })
    );
    expect(parsed).toEqual({
      multiplayer: false,
      driving: false,
      orgCloud: true,
      orgCatalog: true
    });
    expect(
      intersectOrgFeatures(
        { multiplayer: true, driving: true, orgCloud: false, orgCatalog: true },
        { multiplayer: true, driving: false, orgCloud: true, orgCatalog: true }
      )
    ).toEqual({
      multiplayer: true,
      driving: false,
      orgCloud: false,
      orgCatalog: true
    });

    const res = featureDisabledResponse("orgCloud");
    expect(res.status).toBe(403);
    expect(await res.json()).toEqual({ error: "feature_disabled", feature: "orgCloud" });
  });
});
