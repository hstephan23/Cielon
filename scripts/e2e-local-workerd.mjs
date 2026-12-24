#!/usr/bin/env node
// Run after npm ci --prefix edge. Use --serve to leave the verified proxy up
// for Rust or other drivers until SIGINT/SIGTERM. Requires Node 22+, Python 3.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { on, once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import { createRequire } from "node:module";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as sleep } from "node:timers/promises";

const root = resolve(import.meta.dirname, "..");
const { LoroDoc } = createRequire(join(root, "edge/package.json"))("loro-crdt");
const config = "edge/wrangler.local-e2e.jsonc";
const state = await mkdtemp(join(tmpdir(), "cielon-e2e-"));
const children = new Set();
const sockets = new Set();
const stop = new AbortController();
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
  process.on(signal, () => stop.abort(new Error(signal)));
}

async function timeout(promise, what, ms = 10000) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`Timeout waiting for ${what}`)), ms);
    })]);
  } finally {
    clearTimeout(timer);
  }
}

// Give each command its own process group. Wrangler starts a CLI subprocess,
// esbuild and workerd, so terminating just the launcher can leak listeners.
function launch(command, args) {
  stop.signal.throwIfAborted();
  const child = spawn(command, args, {
    cwd: root, detached: true, stdio: ["ignore", "pipe", "pipe"],
    env: { ...process.env, CI: "1", WRANGLER_SEND_METRICS: "false", CLOUDFLARE_LOAD_DEV_VARS_FROM_DOT_ENV: "false" }
  });
  children.add(child);
  child.log = "";
  const record = (data) => { child.log = (child.log + data).slice(-6000); };
  child.stdout.on("data", record);
  child.stderr.on("data", record);
  child.done = new Promise((done) => {
    child.once("error", (error) => { record(error); done(-1); });
    child.once("close", done);
  });
  return child;
}

function signalGroup(child, signal) {
  if (!child.pid) return false;
  try {
    return process.kill(-child.pid, signal);
  } catch (error) {
    if (error.code !== "ESRCH") throw error;
    return false;
  }
}

async function terminate(child) {
  if (!signalGroup(child, "SIGTERM")) return;
  for (let i = 0; i < 40 && signalGroup(child, 0); i++) await sleep(50);
  if (signalGroup(child, 0)) signalGroup(child, "SIGKILL");
  await timeout(child.done, "process shutdown", 5000);
}

async function freePort() {
  const server = createServer();
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const port = server.address().port;
  await new Promise((done) => server.close(done));
  return port;
}

let base;
const token = "e2e@local";
const chat = "/chat2/local-test";
const registry = "/registry/local";
async function http(path, init = {}, expected = 200) {
  const response = await fetch(base + path, {
    signal: AbortSignal.timeout(10000), ...init,
    headers: { authorization: `Bearer ${token}`, ...init.headers }
  });
  if (response.status !== expected) {
    throw new Error(`${path} returned ${response.status}: ${(await response.text()).slice(0, 500)}`);
  }
  return response;
}
const get = async (path) => (await http(path)).json();
const post = async (path, body, headers) => (await http(path, { method: "POST", body, headers })).json();
const control = (action) => post("/__test__/" + action);

async function boot() {
  const wrangler = (...args) => launch(join(root, "edge/node_modules/.bin/wrangler"),
    [...args, "--persist-to", state]);
  const migration = wrangler("d1", "migrations", "apply", "ERRORS_DB", "--local", "-c", config);
  assert.equal(await timeout(migration.done, "D1 migrations", 60000), 0, migration.log);
  children.delete(migration);
  console.log("PASS local D1 migrations");

  const port = await freePort();
  const worker = wrangler("dev", "-c", config, "-c", "edge/vault/wrangler.jsonc",
    "--local", "--ip", "127.0.0.1", "--port", String(port), "--inspector-port", "0");
  const proxy = launch(process.env.PYTHON || "python3", ["scripts/transport-proxy.py",
    "--upstream", `http://127.0.0.1:${port}`, "--rate", "100000000", "--latency-ms", "0"]);
  for (const child of [worker, proxy]) {
    child.done.then((code) => stop.abort(new Error(`${child.spawnfile} exited unexpectedly (${code})`)));
  }
  const output = createInterface({ input: proxy.stdout });
  const [line] = await timeout(once(output, "line"), "proxy startup");
  base = JSON.parse(line).listen;
  output.close();
  const deadline = Date.now() + 60000;
  for (;;) {
    stop.signal.throwIfAborted();
    try {
      assert.deepEqual(await get("/health"), { ok: true, auth: "dev" });
      break;
    } catch (error) {
      if (Date.now() >= deadline || !(error instanceof TypeError)) throw error;
      await sleep(150);
    }
  }
  assert.deepEqual(await get("/__test/health"), { ok: true });
  assert.equal((await get("/vault/local")).available, true);
  console.log("PASS edge health, chaos health and Vault RPC through proxy");
}

// chat2 uses a type byte, little-endian JSON header length, header and payload.
// HTTP pulls prefix each of those frames with its little-endian byte length.
const frame = { hello: 1, state: 2, rowsReq: 3, row: 4, rowsDone: 5, push: 6, ack: 7, error: 11 };
function encode(type, header, payload = new Uint8Array()) {
  const json = Buffer.from(JSON.stringify(header));
  const prefix = Buffer.alloc(5);
  prefix[0] = frame[type];
  prefix.writeUInt32LE(json.length, 1);
  return Buffer.concat([prefix, json, payload]);
}
function decode(bytes) {
  const end = 5 + bytes.readUInt32LE(1);
  assert.ok(end <= bytes.length);
  return { t: bytes[0], ...JSON.parse(bytes.toString("utf8", 5, end)), payload: bytes.subarray(end) };
}
async function pull(after) {
  let bytes = Buffer.from(await (await http(`${chat}/rows?after=${after}`)).arrayBuffer());
  const frames = [];
  while (bytes.length) {
    const end = 4 + bytes.readUInt32LE();
    assert.ok(end <= bytes.length);
    frames.push(decode(bytes.subarray(4, end)));
    bytes = bytes.subarray(end);
  }
  return frames;
}

async function connect(room, device, cursor = 0) {
  const ws = new WebSocket(`${base.replace(/^http/, "ws")}${room}/ws?device=${device}&token=${token}`);
  sockets.add(ws);
  ws.binaryType = "arraybuffer";
  const closed = once(ws, "close").then(() => sockets.delete(ws));
  const messages = on(ws, "message", { close: ["close"] });
  const send = (t, header, payload) => ws.send(room === chat
    ? encode(t, header, payload) : JSON.stringify({ t, ...header }));
  async function read(type) {
    for (;;) {
      const event = await messages.next();
      assert.ok(!event.done, `${room} closed before ${type}`);
      const data = event.value[0].data;
      const msg = room === chat ? decode(Buffer.from(data)) : JSON.parse(data);
      if (msg.t === frame.error || msg.t === "error") throw new Error(JSON.stringify(msg));
      if (msg.t === (room === chat ? frame[type] : type)) return msg;
    }
  }
  const next = (type) => timeout(read(type), `${room} ${device} ${type}`);
  await timeout(once(ws, "open"), `${room} ${device} upgrade`);
  send("hello", { device, cursor });
  return { send, next, closed, hello: await next("state") };
}

async function evict(binding, name) {
  const body = JSON.stringify({ binding, name });
  const status = () => post("/__test/do-status", body);
  const before = await status();
  assert.ok(before.instance);
  assert.deepEqual(await post("/__test/abort-do", body), { ok: true });
  const after = await status();
  assert.ok(after.instance);
  assert.notEqual(after.instance, before.instance);
}

function edit(doc, key, value) {
  const from = doc.version();
  doc.getMap("edits").set(key, value);
  doc.commit();
  return doc.export({ mode: "update", from });
}

async function exercise() {
  await boot();
  const a = await connect(chat, "alpha");
  const b = await connect(chat, "beta");
  assert.equal(a.hello.headSeq, 0);
  assert.equal(b.hello.headSeq, 0);
  const first = new LoroDoc();
  const second = new LoroDoc();
  a.send("push", { batchId: "one" }, edit(first, "alpha", "one"));
  assert.equal((await a.next("ack")).seq, 1);
  const row = await b.next("row");
  assert.equal(row.seq, 1);
  second.import(row.payload);
  assert.deepEqual(second.toJSON(), first.toJSON());

  const snapshot = second.export({ mode: "snapshot" });
  const cp = await post(chat + "/checkpoint?seqCovered=1", snapshot, {
    "x-chat2-frontier": Buffer.from(second.version().encode()).toString("base64")
  });
  assert.equal(cp.pruned, 1);
  // ChatRoom stores opaque bytes. Exercise WASM in workerd too, via SessionRoom.
  assert.ok((await post("/workspace/local/append", snapshot)).ok);
  const serverDoc = new LoroDoc();
  serverDoc.import(new Uint8Array(await (await http("/workspace/local/snapshot")).arrayBuffer()));
  assert.deepEqual(serverDoc.toJSON(), first.toJSON());

  const update = edit(second, "beta", "two");
  assert.equal((await post(chat + "/rows?device=beta&batchId=two", update)).seq, 2);
  first.import((await a.next("row")).payload);
  assert.deepEqual(first.toJSON(), second.toJSON());
  console.log("PASS chat2 WebSockets, HTTP rows, checkpoint and Loro WASM");

  const left = await connect(registry, "alpha");
  const right = await connect(registry, "beta");
  assert.equal(left.hello.seq, 0);
  assert.equal(right.hello.seq, 0);
  const id = "local-test";
  left.send("push", { batch: "sidebar", ops: [{
    kind: "chats", op: "upsert", id, hlc: `${Date.now()}-000001-alpha`,
    set: { id, deviceId: "alpha", title: "Local E2E" }
  }] });
  assert.equal((await left.next("ack")).applied, 1);
  const live = await right.next("rows");
  assert.equal(live.rows[0].fields.title, "Local E2E");
  assert.deepEqual((await get(registry + "/rows?since=0")).rows, live.rows);
  assert.deepEqual((await get(registry + "/rows?since=" + live.seq)).rows, []);
  console.log("PASS registry1 WebSocket push, broadcast and HTTP pull");

  assert.equal((await control("drop-ws")).resets, 4);
  await timeout(Promise.all([a.closed, b.closed, left.closed, right.closed]), "proxy socket drops");
  await evict("CHAT_ROOMS", chat.slice(1));
  await evict("REGISTRY_ROOMS", "reg1/local/e2e");
  console.log("PASS proxy dropped four sockets and both Durable Objects restarted");

  const lost = edit(first, "offline", "three");
  const path = chat + "/rows?device=alpha&batchId=three";
  await control("faults?status=503");
  assert.equal((await (await http(path, { method: "POST", body: lost }, 503)).json()).error, "injected by test proxy");
  await control("clear");
  assert.deepEqual(await post(path, lost), { batchId: "three", seq: 3, dup: false });

  const reader = await connect(chat, "beta", 2);
  assert.equal(reader.hello.headSeq, 3);
  assert.equal(reader.hello.checkpointSeq, 1);
  reader.send("rowsReq", { after: 2 });
  second.import((await reader.next("row")).payload);
  assert.equal((await reader.next("rowsDone")).headSeq, 3);
  assert.deepEqual(second.toJSON(), first.toJSON());

  const cold = new LoroDoc();
  cold.import(new Uint8Array(await (await http(chat + "/checkpoint")).arrayBuffer()));
  const frames = await pull(1);
  assert.deepEqual(frames.map(f => f.t), [frame.state, frame.row, frame.row, frame.rowsDone]);
  assert.deepEqual(frames.slice(1, 3).map(f => f.seq), [2, 3]);
  for (const f of frames.slice(1, 3)) cold.import(f.payload);
  assert.deepEqual(cold.toJSON(), first.toJSON());
  assert.deepEqual((await connect(registry, "beta")).hello.rows, live.rows);
  console.log("PASS HTTP 503, retry, reconnect and convergence from checkpoint plus rows");
}

try {
  const stopped = once(stop.signal, "abort").then(() => { throw stop.signal.reason; });
  await Promise.race([exercise(), stopped]);
  if (process.argv.includes("--serve")) {
    for (const ws of sockets) ws.close();
    console.log(`EDGE_URL=${base} (Ctrl+C to stop)`);
    await stopped;
  }
} catch (error) {
  if (["SIGTERM", "SIGINT", "SIGHUP"].includes(error.message)) {
    if (!process.argv.includes("--serve")) process.exitCode = 1;
  } else {
    for (const child of children) console.error(child.log);
    throw error;
  }
} finally {
  for (const ws of sockets) ws.close();
  await Promise.all([...children].map(terminate));
  await rm(state, { recursive: true, force: true });
}
