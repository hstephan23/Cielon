import { describe, expect, it, vi } from "vitest";
import { gcpZoneToLocationHint, getNamedStub, resolveCloudLocationHint } from "./location";

describe("Cloud Durable Object locationHint", () => {
  it("maps GCE zones to nearest Cloudflare locationHint regions", () => {
    expect(gcpZoneToLocationHint("us-west1-b")).toBe("wnam");
    expect(gcpZoneToLocationHint("us-west4-a")).toBe("wnam");
    expect(gcpZoneToLocationHint("us-central1-a")).toBe("enam");
    expect(gcpZoneToLocationHint("us-east4-c")).toBe("enam");
    expect(gcpZoneToLocationHint("southamerica-east1-b")).toBe("sam");
    expect(gcpZoneToLocationHint("europe-west4-a")).toBe("weur");
    expect(gcpZoneToLocationHint("europe-central2-a")).toBe("eeur");
    expect(gcpZoneToLocationHint("asia-northeast1-a")).toBe("apac");
    expect(gcpZoneToLocationHint("australia-southeast1-a")).toBe("oc");
    expect(gcpZoneToLocationHint("africa-south1-a")).toBe("afr");
    expect(gcpZoneToLocationHint("me-west1-a")).toBe("me");
    expect(gcpZoneToLocationHint("unknown-zone-a")).toBeUndefined();
    expect(gcpZoneToLocationHint(undefined)).toBeUndefined();
  });

  it("prefers explicit CLOUD_DO_LOCATION_HINT and falls back to GCP_ZONE when on gcp", () => {
    expect(
      resolveCloudLocationHint({
        CLOUD_DO_LOCATION_HINT: "weur",
        SANDBOX_PROVIDER: "gcp",
        GCP_ZONE: "us-west1-b"
      })
    ).toBe("weur");
    expect(
      resolveCloudLocationHint({
        CLOUD_DO_LOCATION_HINT: "invalid-hint",
        SANDBOX_PROVIDER: "gcp",
        GCP_ZONE: "us-west1-b"
      })
    ).toBe("wnam");
    expect(
      resolveCloudLocationHint({
        SANDBOX_PROVIDER: "gcp-microvm",
        GCP_ZONE: "us-west1-b"
      })
    ).toBe("wnam");
    expect(
      resolveCloudLocationHint({
        SANDBOX_PROVIDER: "boat",
        GCP_ZONE: "us-west1-b"
      })
    ).toBeUndefined();
    expect(
      resolveCloudLocationHint({
        CLOUD_DO_LOCATION_HINT: "ENAM",
        SANDBOX_PROVIDER: "boat"
      })
    ).toBe("enam");
  });

  it("passes locationHint to DurableObjectNamespace.get only when defined", () => {
    const get = vi.fn(() => ({ stub: true }));
    const idFromName = vi.fn((name: string) => ({ name }));
    const ns = { get, idFromName } as unknown as DurableObjectNamespace;

    getNamedStub(ns, "cloud1/o/u", "wnam");
    expect(get).toHaveBeenLastCalledWith({ name: "cloud1/o/u" }, { locationHint: "wnam" });

    getNamedStub(ns, "cloud1/o/u", undefined);
    expect(get).toHaveBeenLastCalledWith({ name: "cloud1/o/u" });
  });
});
