import { createExecutionContext, env, runInDurableObject } from "cloudflare:test";
import { expect, it, vi } from "vitest";
import type { Env } from "../../src/env";
import worker, {
  ChaosChatRoom, ChaosCloudAccount, ChaosCloudPool, ChaosDeviceRoom, ChaosOrgCloudAccount,
  ChaosOrgRoom, ChaosPreviewRoom, ChaosRegistryRoom, ChaosUserDirectory
} from "../../src/index";

// Wrangler loads this as text. The pool does not use Wrangler's module rules.
vi.mock("../../src/install.sh", () => ({ default: "" }));
// The pool forbids WASM codegen. The Wrangler E2E exercises the real SessionRoom.
vi.mock("../../src/session-room", () => ({ SessionRoom: class {} }));

const enabled = { ...env, AUTH_MODE: "dev", TEST_CHAOS: "1" } as unknown as Env;
const call = (config: Env, action: string, body?: unknown) => worker.fetch(
  new Request(`https://edge/__test/${action}`, body === undefined ? {} : {
    method: "POST", body: JSON.stringify(body)
  }), config, createExecutionContext()
);

it.each([
  ["dev", undefined], ["dev", "0"], ["dev", "true"], ["native", "1"], ["workos", "1"],
  ["hybrid", "1"], ["", "1"]
])("hides every chaos route for auth=%s flag=%s", async (AUTH_MODE, TEST_CHAOS) => {
  const config = { ...enabled, AUTH_MODE, TEST_CHAOS };
  expect((await call(config, "health")).status).toBe(404);
  for (const route of ["do-status", "abort-do"]) {
    expect((await call(config, route, { binding: "CHAT_ROOMS", name: "chat2/test" })).status).toBe(404);
    expect((await call(config, route, {})).status).toBe(404);
  }
});

it("requires the exact path, method, binding and a nonempty DO name", async () => {
  expect(await (await call(enabled, "health")).json()).toEqual({ ok: true });
  expect((await call(enabled, "abort-do")).status).toBe(404);
  expect((await call(enabled, "other", {})).status).toBe(404);
  for (const binding of ["SESSION_ROOMS", "VAULT", "constructor", "__proto__", "unknown", null]) {
    expect((await call(enabled, "abort-do", { binding, name: "test" })).status).toBe(400);
  }
  for (const name of ["", "a b", null, 1]) {
    expect((await call(enabled, "abort-do", { binding: "CHAT_ROOMS", name })).status).toBe(400);
  }
});

// The shared pool binds the original classes. Run the local subclasses in
// a real SQLite DO so state.abort() actually terminates this invocation.
it.each([
  ["CHAT_ROOMS", "CHAT_ROOMS", ChaosChatRoom],
  ["DEVICE_ROOMS", "DEVICE_ROOMS", ChaosDeviceRoom],
  ["REGISTRY_ROOMS", "REGISTRY_ROOMS", ChaosRegistryRoom],
  ["ORG_ROOMS", "ORG_ROOMS", ChaosOrgRoom],
  ["PREVIEW_ROOMS", "PREVIEW_ROOMS", ChaosPreviewRoom],
  ["USER_DIRECTORY", "USER_DIRECTORY", ChaosUserDirectory],
  ["CLOUD_ACCOUNT", "CLOUD_ACCOUNTS", ChaosCloudAccount],
  ["ORG_CLOUD_ACCOUNT", "ORG_CLOUD_ACCOUNTS", ChaosOrgCloudAccount],
  ["CLOUD_POOL", "CLOUD_POOL", ChaosCloudPool]
] as const)("aborts %s only in the opted-in worker", async (binding, key, Room) => {
  const name = `test/${binding}`;
  const ns = env.TEST_LOG;
  const config = {
    ...enabled,
    [key]: {
      idFromName: (s: string) => ns.idFromName(s),
      get: (id: DurableObjectId) => ({
        fetch: (url: string, init: RequestInit) => runInDurableObject(ns.get(id), async (_, state) => {
          expect(state.id.toString()).toBe(ns.idFromName(name).toString());
          return new Room(state, enabled).fetch(new Request(url, init));
        })
      })
    }
  };
  const status = await call(config, "do-status", { binding, name });
  expect(await status.json()).toEqual({ instance: expect.any(String) });
  const result = await call(config, "abort-do", { binding, name });
  expect(result.status).toBe(200);
  expect(await result.json()).toEqual({ ok: true });
});
