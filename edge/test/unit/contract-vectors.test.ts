import fs from "node:fs";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";

vi.mock("cloudflare:workers", () => ({
  DurableObject: class {},
  WorkflowEntrypoint: class {},
  WorkerEntrypoint: class {}
}));

import { decodeFrame, encodeFrame, FRAME, MAX_HEADER_BYTES, RELAY_FRAME_TYPES } from "../../src/chat-frames";
import { chatRoute } from "../../src/chat-route";
import { runnerTokenMessage, verifyEd25519 } from "../../src/cloud/crypto";
import { signMicrovmRequest } from "../../src/cloud/providers/gcp-microvm";
import { deviceLinkMessage } from "../../src/device-link";
import { decodeDeviceFrame, encodeDeviceFrame, NUDGE_KIND } from "../../src/device-room";
import {
  deriveNativeUserId,
  deviceCertMessage,
  nativeDeviceRevokeMessage,
  nativeStepUpMessage,
  nativeTokenMessage,
  verifyDeviceDelegationCert
} from "../../src/native-auth";
import {
  canonicalJson,
  orgKeyProofMessage,
  pluginKeyFingerprint,
  verifyCatalogPackage,
  verifyOrgKeyProof
} from "../../src/org-catalog";
import { orgFeatures, parseOrgFeaturesHeader } from "../../src/org-features";
import { DEFAULT_ORG_POLICIES, parseOrgPolicyPatch } from "../../src/org-policies";
import { PLUGIN_KEY_PROOF_PREFIX } from "../../src/plugin-keys";
import { previewAdmits, previewCatalog, previewSignal } from "../../src/preview-room";
import { applyOp, encodeHlc, validateOp, type Op, type Row } from "../../src/registry-core";
import { isOwnerDrivenReason, isSharedPeerGrant } from "../../src/share-types";
import { handleVaultRoute } from "../../src/vault-routes";
import type { Env } from "../../src/env";
import type { Verified } from "../../src/auth";

const CONTRACTS_DIR = path.resolve(import.meta.dirname, "../../../contracts/v1");
const EDGE_SRC_DIR = path.resolve(import.meta.dirname, "../../src");

function loadContract<T>(name: string): T {
  return JSON.parse(fs.readFileSync(path.join(CONTRACTS_DIR, name), "utf8")) as T;
}

function fromHex(hexStr: string): Uint8Array {
  if (hexStr.length % 2 !== 0) throw new Error(`odd hex length: ${hexStr}`);
  const out = new Uint8Array(hexStr.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = Number.parseInt(hexStr.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function toHex(bytes: Uint8Array): string {
  return [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
}

describe("contracts/v1/chat2-frames.json", () => {
  interface Chat2Fixture {
    maxHeaderBytes: number;
    relayFrameTypes: Array<{ code: number; tsKey: string; rustConst: string }>;
    frameVectors: Array<{
      code: number;
      tsKey: string;
      rustConst: string;
      isRelay: boolean;
      header: Record<string, unknown>;
      payloadHex: string;
      wireHex: string;
    }>;
    controlGrantsSync: Array<{
      name: string;
      header: Record<string, unknown>;
      payloadJson: unknown;
      wireHex: string;
      expected: {
        headSeq: number;
        supportsControlGrants: boolean;
        ownerDrivenReason: string | null;
        grantCount: number;
      };
    }>;
    errorCodes: Array<{
      code: string;
      known: boolean;
      header: Record<string, unknown>;
    }>;
    malformedFrames: Array<{ name: string; wireHex: string }>;
  }

  const fixture = loadContract<Chat2Fixture>("chat2-frames.json");

  it("matches every opcode 0x01..0x20, RELAY_FRAME_TYPES parity, and exact wireHex bytes", () => {
    expect(MAX_HEADER_BYTES).toBe(fixture.maxHeaderBytes);
    expect(fixture.frameVectors).toHaveLength(32);

    const expectedRelaySet = new Set(fixture.relayFrameTypes.map((r) => r.code));
    expect(RELAY_FRAME_TYPES).toEqual(expectedRelaySet);

    for (const vec of fixture.frameVectors) {
      const tsCode = (FRAME as Record<string, number>)[vec.tsKey];
      expect(tsCode, vec.tsKey).toBe(vec.code);
      expect(RELAY_FRAME_TYPES.has(vec.code), vec.tsKey).toBe(vec.isRelay);

      const payload = fromHex(vec.payloadHex);
      const encoded = encodeFrame(vec.code as (typeof FRAME)[keyof typeof FRAME], vec.header, payload);
      expect(toHex(encoded), `wireHex mismatch for ${vec.tsKey}`).toBe(vec.wireHex);

      const decoded = decodeFrame(fromHex(vec.wireHex));
      expect(decoded, `decode failed for ${vec.tsKey}`).toBeDefined();
      expect(decoded!.type).toBe(vec.code);
      expect(decoded!.header).toEqual(vec.header);
      expect(toHex(decoded!.payload)).toBe(vec.payloadHex);
    }

    for (const bad of fixture.malformedFrames) {
      expect(decodeFrame(fromHex(bad.wireHex)), bad.name).toBeUndefined();
    }
  });

  it("round-trips controlGrantsSync with ownerDrivenReason and error frame vectors", () => {
    for (const entry of fixture.controlGrantsSync) {
      const decoded = decodeFrame(fromHex(entry.wireHex));
      expect(decoded, entry.name).toBeDefined();
      expect(decoded!.type).toBe(FRAME.controlGrantsSync);
      expect(decoded!.header).toEqual(entry.header);
      const parsedPayload = JSON.parse(new TextDecoder().decode(decoded!.payload)) as unknown;
      expect(parsedPayload).toEqual(entry.payloadJson);
      if (entry.expected.ownerDrivenReason !== null) {
        expect(isOwnerDrivenReason(entry.expected.ownerDrivenReason)).toBe(true);
      }
    }

    for (const err of fixture.errorCodes) {
      const wire = encodeFrame(FRAME.error, err.header);
      const decoded = decodeFrame(wire);
      expect(decoded?.type).toBe(FRAME.error);
      expect(decoded?.header.code).toBe(err.code);
      if (err.code === "provider_tos_owner_only") {
        expect(isOwnerDrivenReason(err.header.reason)).toBe(true);
      }
    }
  });
});

describe("contracts/v1/registry1-frames.json", () => {
  interface RegistryFixture {
    hlcVectors: Array<{ ms: number; counter: number; device: string; encoded: string }>;
    clientFrames: {
      helloInitial: Record<string, unknown>;
      helloResume: Record<string, unknown>;
      push: { t: string; batch: string; ops: Op[] };
      presence: Record<string, unknown>;
      probe: Record<string, unknown>;
    };
    serverFrames: {
      state: { t: string; seq: number; full: boolean; gcFloor: number; rows: Row[]; presence: Record<string, number> };
      rows: { t: string; seq: number; rows: Row[] };
      ack: { t: string; batch: string; seq: number; applied: number };
      ackWithRejected: {
        t: string;
        batch: string;
        seq: number;
        applied: number;
        rejected: Array<{ kind: string; id: string; error: string }>;
      };
      errorTransient: Record<string, unknown>;
      errorPermanent: Record<string, unknown>;
      errorNotOwner: Record<string, unknown>;
      presence: Record<string, unknown>;
      probeOk: Record<string, unknown>;
    };
    opValidationVectors: {
      valid: Op[];
      invalid: Array<{ name: string; op: Op; expectedErrorContains: string }>;
    };
    applyOpVectors: Array<{
      name: string;
      initial: Row;
      op: Op;
      expectedChanged: boolean;
      expectedDeleted: boolean;
      expectedFields: Record<string, unknown>;
    }>;
  }

  const fixture = loadContract<RegistryFixture>("registry1-frames.json");

  it("matches HLC encoding, op validation, LWW applyOp, and canonical frame shapes", () => {
    for (const h of fixture.hlcVectors) {
      expect(encodeHlc(h.ms, h.counter, h.device)).toBe(h.encoded);
    }

    for (const op of fixture.clientFrames.push.ops) {
      expect(validateOp(op), `${op.kind}/${op.id}`).toBeNull();
    }
    for (const op of fixture.opValidationVectors.valid) {
      expect(validateOp(op), `${op.kind}/${op.id}`).toBeNull();
    }
    for (const bad of fixture.opValidationVectors.invalid) {
      const err = validateOp(bad.op);
      expect(err, bad.name).not.toBeNull();
      expect(err!, bad.name).toContain(bad.expectedErrorContains);
    }

    for (const vec of fixture.applyOpVectors) {
      const res = applyOp(vec.initial, vec.op);
      expect(res.changed, vec.name).toBe(vec.expectedChanged);
      expect(res.row?.deleted, vec.name).toBe(vec.expectedDeleted);
      expect(res.row?.fields, vec.name).toEqual(vec.expectedFields);
    }

    expect(fixture.serverFrames.ackWithRejected.t).toBe("ack");
    expect(fixture.serverFrames.ackWithRejected.rejected).toHaveLength(1);
    expect(fixture.serverFrames.errorPermanent.permanent).toBe(true);
    expect(fixture.serverFrames.probeOk.t).toBe("probe-ok");
  });
});

describe("contracts/v1/device-room-frames.json", () => {
  interface DeviceRoomFixture {
    kinds: Record<string, string>;
    closeCodes: { hostSuperseded: { code: number; reason: string } };
    frameVectors: Array<{
      name: string;
      header: Parameters<typeof encodeDeviceFrame>[0];
      payloadHex: string;
      wireHex: string;
    }>;
    sharedPeerGrants: {
      permanentDriver: unknown;
      temporaryControlGrantDriver: unknown;
      forwardCompatWithUnknownField: unknown;
    };
  }

  const fixture = loadContract<DeviceRoomFixture>("device-room-frames.json");

  it("encodes and decodes every virtual-socket frame byte-for-byte", () => {
    expect(fixture.kinds.nudge).toBe(NUDGE_KIND);
    expect(fixture.closeCodes.hostSuperseded.code).toBe(4409);

    const deviceRoomSrc = fs.readFileSync(path.join(EDGE_SRC_DIR, "device-room.ts"), "utf8");
    expect(deviceRoomSrc).toContain(`close(4409, "${fixture.closeCodes.hostSuperseded.reason}")`);

    for (const vec of fixture.frameVectors) {
      const payload = fromHex(vec.payloadHex);
      const encoded = encodeDeviceFrame(vec.header, payload);
      expect(toHex(encoded), `wireHex mismatch for ${vec.name}`).toBe(vec.wireHex);

      const decoded = decodeDeviceFrame(fromHex(vec.wireHex));
      expect(decoded.header, vec.name).toEqual(vec.header);
      expect(toHex(decoded.payload), vec.name).toBe(vec.payloadHex);
    }
  });

  it("validates SharedPeerGrant fixtures including temporary controlGrantId/expiresAt/hostDeviceId", () => {
    expect(isSharedPeerGrant(fixture.sharedPeerGrants.permanentDriver)).toBe(true);
    expect(isSharedPeerGrant(fixture.sharedPeerGrants.temporaryControlGrantDriver)).toBe(true);
    expect(isSharedPeerGrant(fixture.sharedPeerGrants.forwardCompatWithUnknownField)).toBe(true);
  });
});

describe("contracts/v1/org-policies.json", () => {
  interface OrgPoliciesFixture {
    defaultOrgPolicies: typeof DEFAULT_ORG_POLICIES;
    validPolicies: Array<{ name: string; value: Record<string, unknown> }>;
    validPolicyPatches: Array<Record<string, unknown>>;
    invalidPolicyPatches: Array<{ name: string; patch: Record<string, unknown> }>;
    orgFeatures: {
      explicitFixtures: Array<{
        name: string;
        env: Record<string, string>;
        target: { userId: string; orgId?: string };
        features: { multiplayer: boolean; driving: boolean; orgCloud: boolean; orgCatalog: boolean };
      }>;
      normalizationVector: {
        input: Record<string, unknown>;
        expectedNormalized: Record<string, unknown>;
      };
    };
    forwardCompatUnknownFields: {
      orgFeaturesWithUnknown: Record<string, unknown>;
    };
  }

  const fixture = loadContract<OrgPoliciesFixture>("org-policies.json");

  it("matches DEFAULT_ORG_POLICIES, parseOrgPolicyPatch, and orgFeatures", () => {
    expect(DEFAULT_ORG_POLICIES).toEqual(fixture.defaultOrgPolicies);

    for (const entry of fixture.validPolicies) {
      expect(parseOrgPolicyPatch(entry.value), entry.name).toEqual(entry.value);
    }
    for (const patch of fixture.validPolicyPatches) {
      expect(parseOrgPolicyPatch(patch)).toEqual(patch);
    }
    for (const bad of fixture.invalidPolicyPatches) {
      expect(parseOrgPolicyPatch(bad.patch), bad.name).toBeUndefined();
    }

    for (const entry of fixture.orgFeatures.explicitFixtures) {
      expect(orgFeatures(entry.env, entry.target), entry.name).toEqual(entry.features);
      expect(parseOrgFeaturesHeader(JSON.stringify(entry.features)), entry.name).toEqual(entry.features);
    }

    expect(
      parseOrgFeaturesHeader(JSON.stringify(fixture.orgFeatures.normalizationVector.input))
    ).toEqual(fixture.orgFeatures.normalizationVector.expectedNormalized);

    expect(
      parseOrgFeaturesHeader(JSON.stringify(fixture.forwardCompatUnknownFields.orgFeaturesWithUnknown))
    ).toEqual({
      multiplayer: true,
      driving: false,
      orgCloud: true,
      orgCatalog: false
    });
  });
});

describe("contracts/v1/preview-signals.json", () => {
  interface PreviewFixture {
    admitsVectors: Array<{ connected: number; reconnecting: boolean; signIn: boolean; expected: boolean }>;
    validServices: Array<{ name: string; device: string; service: Record<string, unknown> }>;
    invalidServices: Array<{ name: string; device: string; service: Record<string, unknown> }>;
    validSignals: Array<{ name: string; signal: Record<string, unknown> }>;
    invalidSignals: Array<{ name: string; signal: Record<string, unknown> }>;
  }

  const fixture = loadContract<PreviewFixture>("preview-signals.json");

  it("enforces previewAdmits, previewCatalog, and previewSignal constraints", () => {
    for (const v of fixture.admitsVectors) {
      expect(previewAdmits(v.connected, v.reconnecting, v.signIn)).toBe(v.expected);
    }
    for (const entry of fixture.validServices) {
      const cleaned = previewCatalog([entry.service], entry.device);
      expect(cleaned, entry.name).toBeDefined();
      expect(cleaned).toHaveLength(1);
      expect(cleaned![0]!.id).toBe(entry.service.id);
    }
    for (const bad of fixture.invalidServices) {
      expect(previewCatalog([bad.service], bad.device), bad.name).toBeUndefined();
    }
    for (const entry of fixture.validSignals) {
      expect(previewSignal(entry.signal), entry.name).toEqual(entry.signal);
    }
    for (const bad of fixture.invalidSignals) {
      expect(previewSignal(bad.signal), bad.name).toBeUndefined();
    }
  });
});

describe("contracts/v1/crypto-vectors.json", () => {
  interface CryptoFixture {
    nativeAuth: {
      deriveUserId: Array<{ name: string; rootPubKey: string; expectedUserId: string }>;
      deviceDelegationCert: {
        cert: Parameters<typeof deviceCertMessage>[0];
        canonicalMessage: string;
        canonicalHex: string;
        signature: string;
        verifyAtMs: number;
      };
      tokenProof: {
        userId: string;
        deviceId: string;
        orgId: string;
        nonce: string;
        canonicalMessage: string;
        canonicalHex: string;
        publicKey: string;
        signature: string;
      };
      stepUpProof: {
        userId: string;
        deviceId: string;
        nonce: string;
        canonicalMessage: string;
        canonicalHex: string;
        publicKey: string;
        signature: string;
      };
      deviceRevokeProof: {
        userId: string;
        targetDeviceId: string;
        nonce: string;
        canonicalMessage: string;
        canonicalHex: string;
        publicKey: string;
        signature: string;
      };
    };
    deviceLinkProof: {
      target: string;
      connId: string;
      ts: number;
      canonicalMessage: string;
      canonicalHex: string;
      publicKey: string;
      signature: string;
    };
    runnerTokenProof: {
      orgId: string;
      userId: string;
      deviceId: string;
      ts: number;
      canonicalMessage: string;
      canonicalHex: string;
      publicKey: string;
      signature: string;
    };
    orgCatalog: {
      canonicalJsonVectors: Array<{ input: unknown; expected: string }>;
      keyFingerprint: { publicKey: string; expectedFingerprint: string };
      orgKeyProof: {
        orgId: string;
        publicKey: string;
        canonicalMessage: string;
        canonicalHex: string;
        signature: string;
      };
      pluginKeyProof: {
        publicKey: string;
        canonicalMessage: string;
        canonicalHex: string;
        signature: string;
      };
      signedPluginPackage: {
        kind: "plugin";
        id: string;
        version: string;
        packageJson: string;
        expectedSha256: string;
        publicKey: string;
        signature: string;
      };
    };
    microvmHmac: Array<{
      name: string;
      secret: string;
      tsMs: number;
      method: string;
      pathAndQuery: string;
      body: string;
      signatureHex: string;
    }>;
  }

  const fixture = loadContract<CryptoFixture>("crypto-vectors.json");

  it("verifies all Ed25519 native-auth, device-link, runner, catalog, and HMAC microVM vectors", async () => {
    const enc = new TextEncoder();

    for (const d of fixture.nativeAuth.deriveUserId) {
      expect(await deriveNativeUserId(d.rootPubKey), d.name).toBe(d.expectedUserId);
    }

    const certVec = fixture.nativeAuth.deviceDelegationCert;
    expect(deviceCertMessage(certVec.cert)).toBe(certVec.canonicalMessage);
    expect(toHex(enc.encode(certVec.canonicalMessage))).toBe(certVec.canonicalHex);
    const verifiedCert = await verifyDeviceDelegationCert(certVec.cert, certVec.signature, certVec.verifyAtMs);
    expect(verifiedCert).toBeDefined();
    expect(verifiedCert?.userId).toBe(certVec.cert.userId);

    const tok = fixture.nativeAuth.tokenProof;
    expect(nativeTokenMessage(tok.userId, tok.deviceId, tok.orgId, tok.nonce)).toBe(tok.canonicalMessage);
    expect(await verifyEd25519(tok.publicKey, tok.canonicalMessage, tok.signature)).toBe(true);

    const step = fixture.nativeAuth.stepUpProof;
    expect(nativeStepUpMessage(step.userId, step.deviceId, step.nonce)).toBe(step.canonicalMessage);
    expect(await verifyEd25519(step.publicKey, step.canonicalMessage, step.signature)).toBe(true);

    const rev = fixture.nativeAuth.deviceRevokeProof;
    expect(nativeDeviceRevokeMessage(rev.userId, rev.targetDeviceId, rev.nonce)).toBe(rev.canonicalMessage);
    expect(await verifyEd25519(rev.publicKey, rev.canonicalMessage, rev.signature)).toBe(true);

    const dl = fixture.deviceLinkProof;
    expect(deviceLinkMessage(dl.target, dl.connId, dl.ts)).toBe(dl.canonicalMessage);
    expect(await verifyEd25519(dl.publicKey, dl.canonicalMessage, dl.signature)).toBe(true);

    const rt = fixture.runnerTokenProof;
    expect(runnerTokenMessage(rt.orgId, rt.userId, rt.deviceId, rt.ts)).toBe(rt.canonicalMessage);
    expect(await verifyEd25519(rt.publicKey, rt.canonicalMessage, rt.signature)).toBe(true);

    for (const cv of fixture.orgCatalog.canonicalJsonVectors) {
      expect(canonicalJson(cv.input)).toBe(cv.expected);
    }
    expect(await pluginKeyFingerprint(fixture.orgCatalog.keyFingerprint.publicKey)).toBe(
      fixture.orgCatalog.keyFingerprint.expectedFingerprint
    );

    const okp = fixture.orgCatalog.orgKeyProof;
    expect(orgKeyProofMessage(okp.orgId, okp.publicKey)).toBe(okp.canonicalMessage);
    expect(await verifyOrgKeyProof(okp.orgId, okp.publicKey, okp.signature)).toBe(true);

    const pkp = fixture.orgCatalog.pluginKeyProof;
    expect(`${PLUGIN_KEY_PROOF_PREFIX}${pkp.publicKey}`).toBe(pkp.canonicalMessage);
    expect(await verifyEd25519(pkp.publicKey, pkp.canonicalMessage, pkp.signature)).toBe(true);

    const pkg = fixture.orgCatalog.signedPluginPackage;
    const verifiedPkg = await verifyCatalogPackage({
      kind: pkg.kind,
      id: pkg.id,
      version: pkg.version,
      rawBytes: enc.encode(pkg.packageJson),
      expectedSha256: pkg.expectedSha256
    });
    expect(verifiedPkg.ok).toBe(true);
    if (verifiedPkg.ok) {
      expect(verifiedPkg.signingKey).toBe(pkg.publicKey);
      expect(verifiedPkg.signature).toBe(pkg.signature);
    }

    for (const vec of fixture.microvmHmac) {
      const sig = await signMicrovmRequest(vec.secret, vec.tsMs, vec.method, vec.pathAndQuery, vec.body);
      expect(sig, vec.name).toBe(vec.signatureHex);
    }
  });
});

describe("contracts/v1/http-routes.json", () => {
  interface HttpRoutesFixture {
    routes: Array<{
      group: string;
      method: string;
      path: string;
      examplePath: string;
      auth: string;
      websocket?: boolean;
    }>;
    deprecatedOrAbsentRoutes: Array<{
      group: string;
      method: string;
      path: string;
      examplePath: string;
      expectedStatus: number;
    }>;
    errorCodes: Array<{ code: string; status: number }>;
  }

  const fixture = loadContract<HttpRoutesFixture>("http-routes.json");

  it("verifies chat2 routes against real chatRoute handler and confirms /heal returns 404", async () => {
    const stubNamespace = {
      idFromName: (name: string) => name as unknown as DurableObjectId,
      get: () => ({
        fetch: async (req: Request) =>
          new Response(JSON.stringify({ routedTo: new URL(req.url).pathname, method: req.method }), { status: 200 })
      })
    } as unknown as Env["CHAT_ROOMS"];

    const env = { CHAT_ROOMS: stubNamespace };

    for (const r of fixture.routes.filter((x) => x.group === "chat2")) {
      const headers: Record<string, string> = r.websocket ? { upgrade: "websocket" } : {};
      const req = new Request(`https://edge.test${r.examplePath}`, { method: r.method, headers });
      const res = await chatRoute(req, env, "user_1", "org_1");
      expect(res, `${r.method} ${r.path}`).toBeDefined();
      expect(res!.status, `${r.method} ${r.path}`).toBe(200);

      if (r.websocket) {
        const nonWs = await chatRoute(new Request(`https://edge.test${r.examplePath}`, { method: r.method }), env, "user_1", "org_1");
        expect(nonWs?.status, `${r.method} ${r.path} without upgrade`).toBe(426);
      }
    }

    for (const dead of fixture.deprecatedOrAbsentRoutes.filter((x) => x.group === "chat2")) {
      const req = new Request(`https://edge.test${dead.examplePath}`, { method: dead.method });
      const res = await chatRoute(req, env, "user_1", "org_1");
      expect(res?.status, `${dead.method} ${dead.path}`).toBe(dead.expectedStatus);
    }
  });

  it("verifies vault routes match handleVaultRoute dispatch (never 404 for known routes)", async () => {
    const auth: Verified = { userId: "user_1", orgId: "org_1", kind: "user" };
    const env = {} as Env; // VAULT undefined -> returns 503 for matched personal vault routes (not 404!)

    for (const r of fixture.routes.filter((x) => x.group === "vault" && !x.path.startsWith("/vault/org/"))) {
      const url = new URL(`https://edge.test${r.examplePath}`);
      const req = new Request(url.toString(), { method: r.method });
      const res = await handleVaultRoute(req, env, auth, url);
      expect(res, `${r.method} ${r.path}`).toBeDefined();
      expect(res!.status, `${r.method} ${r.path}`).toBe(503);
    }
  });

  it("verifies all remaining route groups exist in Edge route handlers", () => {
    const indexSrc = fs.readFileSync(path.join(EDGE_SRC_DIR, "index.ts"), "utf8");
    const orgRouteSrc = fs.readFileSync(path.join(EDGE_SRC_DIR, "org-route.ts"), "utf8");
    const deviceLinkSrc = fs.readFileSync(path.join(EDGE_SRC_DIR, "device-link.ts"), "utf8");
    const previewRouteSrc = fs.readFileSync(path.join(EDGE_SRC_DIR, "preview-route.ts"), "utf8");
    const authRoutesSrc = fs.readFileSync(path.join(EDGE_SRC_DIR, "auth-routes.ts"), "utf8");
    const nativeAuthSrc = fs.readFileSync(path.join(EDGE_SRC_DIR, "native-auth-routes.ts"), "utf8");
    const pluginKeysSrc = fs.readFileSync(path.join(EDGE_SRC_DIR, "plugin-keys.ts"), "utf8");
    const vaultRoutesSrc = fs.readFileSync(path.join(EDGE_SRC_DIR, "vault-routes.ts"), "utf8");

    const sourceByGroup: Record<string, string> = {
      health: indexSrc,
      registry: indexSrc,
      device: deviceLinkSrc,
      org: orgRouteSrc,
      preview: previewRouteSrc,
      auth: authRoutesSrc,
      native_auth: nativeAuthSrc,
      plugin_keys: pluginKeysSrc,
      vault: vaultRoutesSrc
    };

    for (const r of fixture.routes) {
      if (r.group === "chat2") continue;
      const src = sourceByGroup[r.group];
      expect(src, `missing source mapping for group ${r.group}`).toBeDefined();
      const staticSegments = r.path
        .split("/")
        .filter((seg) => seg.length > 0 && !seg.startsWith(":"));
      for (const seg of staticSegments) {
        expect(src, `${r.method} ${r.path} segment "${seg}"`).toContain(seg);
      }
    }

    expect(fixture.errorCodes.some((e) => e.code === "feature_disabled" && e.status === 403)).toBe(true);
    expect(fixture.errorCodes.some((e) => e.code === "provider_tos_owner_only" && e.status === 403)).toBe(true);
  });
});
