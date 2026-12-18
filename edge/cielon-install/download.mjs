import { page } from "./page.mjs";

function respond(body, status, headers = {}) {
  return new Response(body, {
    status,
    headers: {
      "cache-control": "private, no-store",
      "x-content-type-options": "nosniff",
      "content-type": "text/plain; charset=utf-8",
      ...headers
    }
  });
}

function configuredOrigin(value) {
  if (typeof value !== "string") return null;
  const trimmed = value.trim().replace(/\/+$/, "");
  return trimmed.startsWith("https://") ? trimmed : null;
}

async function checkMembership(env, edge, code) {
  // Exchange a single-use AuthKit code. No session tokens go to the installer.
  const exchange = await env.EDGE.fetch(new Request(edge + "/auth/exchange", {
    method: "POST",
    redirect: "manual",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ code })
  }));
  if (!exchange.ok) return exchange.status === 401 ? 401 : 503;
  const { accessToken } = await exchange.json();
  if (!accessToken || typeof accessToken !== "string") return 503;
  return checkToken(env, edge, "Bearer " + accessToken);
}

async function checkToken(env, edge, authorization) {
  if (!authorization || !/^Bearer [^\s,]+$/.test(authorization)) return 401;
  const memberships = await env.EDGE.fetch(new Request(edge + "/auth/orgs", {
    redirect: "manual",
    headers: { authorization }
  }));
  if (!memberships.ok) return [401, 403].includes(memberships.status) ? memberships.status : 503;
  const { orgs } = await memberships.json();
  if (!env.TEAM || !Array.isArray(orgs)) return 503;
  return orgs.some(org => org?.organizationId === env.TEAM) ? 200 : 403;
}

async function handleInstallerDownload(request, env, edge, key, expectedSize, contentType, filename) {
  if (request.method !== "POST") return respond("Sign in required", 401);
  if (!edge) return respond("Download unavailable", 503);
  const length = Number(request.headers.get("content-length"));
  const mediaType = (request.headers.get("content-type") || "").split(";")[0].trim().toLowerCase();
  if (!Number.isInteger(length) || length < 1 || length > 4096 || mediaType !== "text/plain") {
    return respond("Invalid request", 400);
  }
  try {
    const code = await request.text();
    if (!/^[!-~]{1,4096}$/.test(code)) return respond("Invalid code", 400);
    const status = await checkMembership(env, edge, code);
    if (status !== 200) return respond("Download unavailable", status);
    const build = await env.BUILDS.get(key);
    if (!build || (expectedSize !== null && build.size !== expectedSize)) {
      return respond("Build unavailable", 503);
    }
    return respond(build.body, 200, {
      "content-type": contentType,
      "content-disposition": `attachment; filename="${filename}"`,
      "content-length": String(build.size)
    });
  } catch {
    return respond("Download unavailable", 503);
  }
}

export async function serve(request, env, installer, envelope, assets = {}, windows = null) {
  const { pathname, search } = new URL(request.url);
  if (search) return respond("Unexpected parameters", 400);
  const installOrigin = configuredOrigin(env.INSTALL_ORIGIN);
  if (pathname === "/" && request.method === "GET") {
    if (!installOrigin) return respond("Installer unavailable", 503);
    return page(installer, installOrigin, windows);
  }
  if (pathname === "/install.rb" && request.method === "GET") return respond(installer, 200);
  if (pathname === "/install.ps1" && request.method === "GET") {
    return windows?.installer ? respond(windows.installer, 200) : respond("Not found", 404);
  }
  if (request.method === "GET" && Object.hasOwn(assets, pathname)) {
    const [body, contentType] = assets[pathname];
    return new Response(body, {
      status: 200,
      headers: {
        "content-type": contentType,
        "cache-control": "public, max-age=86400",
        "x-content-type-options": "nosniff"
      }
    });
  }
  if (pathname === "/updates/manifest.json" && request.method === "GET") {
    return respond(JSON.stringify(envelope), 200, { "content-type": "application/json" });
  }
  if (pathname === "/updates/manifest-windows-x86_64.json" && request.method === "GET") {
    return windows?.envelope
      ? respond(JSON.stringify(windows.envelope), 200, { "content-type": "application/json" })
      : respond("Not found", 404);
  }
  const release = JSON.parse(envelope.payload);
  const archive = `cielon-${release.version}-macos-arm64-app.tar.gz`;
  const edge = configuredOrigin(env.EDGE_URL);
  if (pathname === "/updates/" + archive && request.method === "GET") {
    if (!edge) return respond("Download unavailable", 503);
    try {
      const status = await checkToken(env, edge, request.headers.get("authorization"));
      if (status !== 200) return respond("Download unavailable", status);
      const build = await env.BUILDS.get("macos/" + release.sha256 + ".tar.gz");
      if (!build || build.size !== release.bytes) return respond("Build unavailable", 503);
      return respond(build.body, 200, {
        "content-type": "application/gzip",
        "content-disposition": `attachment; filename="${archive}"`,
        "content-length": String(build.size)
      });
    } catch {
      return respond("Download unavailable", 503);
    }
  }
  if (windows?.envelope) {
    const win = JSON.parse(windows.envelope.payload);
    const winArchive = `cielon-${win.version}-windows-x86_64.zip`;
    if (pathname === "/updates/" + winArchive && request.method === "GET") {
      if (!edge) return respond("Download unavailable", 503);
      try {
        const status = await checkToken(env, edge, request.headers.get("authorization"));
        if (status !== 200) return respond("Download unavailable", status);
        const build = await env.BUILDS.get("windows/" + win.sha256 + ".zip");
        if (!build || build.size !== win.bytes) return respond("Build unavailable", 503);
        return respond(build.body, 200, {
          "content-type": "application/zip",
          "content-disposition": `attachment; filename="${winArchive}"`,
          "content-length": String(build.size)
        });
      } catch {
        return respond("Download unavailable", 503);
      }
    }
    if (pathname === "/windows") {
      return handleInstallerDownload(
        request,
        env,
        edge,
        "windows/" + win.setupSha256 + "-setup.exe",
        win.setupBytes,
        "application/octet-stream",
        `Cielon-${win.version}-x86_64-setup.exe`
      );
    }
  }
  if (pathname !== "/macos") return respond("Not found", 404);
  return handleInstallerDownload(
    request,
    env,
    edge,
    "macos/" + release.dmgSha256 + ".dmg",
    null,
    "application/x-apple-diskimage",
    `Cielon-${release.version}-arm64.dmg`
  );
}
