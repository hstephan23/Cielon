export const CLOUD_UNIT_NAME = "cielon-cloud.service";

export const CLOUD_BOOT_UNIT_NAME = "cielon-cloud-boot.service";
export const CLOUD_BOOT_UNIT = `[Unit]
Description=Start the Cielon Cloud engine when the machine comes back

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/bin/systemctl start --no-block ${CLOUD_UNIT_NAME}

[Install]
WantedBy=multi-user.target
`;

export const REPAIR_ENGINE_SCRIPT = `#!/bin/sh
# Cielon Cloud: put back a missing cielon-engine (edge/src/cloud/install-script.ts).
home="\${CIELON_CLOUD_HOME:-$HOME}"
cur="$home/.cielon-app/app/current"
# A \`current\` naming no installed version (a machine restored from a snapshot
# got back the link from before an update that had removed its version):
# pointed at the newest version installed, or the unit can't start at all.
if [ ! -x "$cur/cielon" ] && [ ! -L "$cur/cielon" ]; then
  best="$(ls -1 "$home/.cielon-app/app" 2>/dev/null | grep -E '^[0-9]+[.][0-9]+[.][0-9]+' | sort -V |
    while read -r v; do { [ -x "$home/.cielon-app/app/$v/cielon" ] || [ -L "$home/.cielon-app/app/$v/cielon" ]; } && echo "$v"; done | tail -n 1)"
  [ -n "$best" ] && ln -sfn "$home/.cielon-app/app/$best" "$cur" &&
    echo "cielon cloud: current named a missing version; now $best"
fi
[ -x "$cur/cielon" ] || [ -L "$cur/cielon" ] || exit 0
[ -f "$cur/cielon-engine" ] && exit 0
dest="$(readlink -f "$cur")" || exit 0
ver="$(basename "$dest")"
case "$ver" in
  "" | *[!A-Za-z0-9._+-]*) exit 0 ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *) exit 0 ;;
esac
[ -n "\${CIELON_EDGE_URL:-}" ] || exit 0
tmp="$(mktemp -d "$home/.cielon-app/.repair.XXXXXX")" || exit 0
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --retry 3 --connect-timeout 15 --speed-limit 1048576 --speed-time 15 \\
  -o "$tmp/cielon.tar.gz" "$CIELON_EDGE_URL/releases/cielon-$ver-linux-$arch.tar.gz" || exit 0
tar -xzf "$tmp/cielon.tar.gz" -C "$tmp" "cielon-$ver-linux-$arch/cielon-engine" || exit 0
chmod 755 "$tmp/cielon-$ver-linux-$arch/cielon-engine"
mv -f "$tmp/cielon-$ver-linux-$arch/cielon-engine" "$dest/cielon-engine"
echo "cielon cloud: put back cielon-engine for $ver"
`;

export const ENSURE_REPAIR =
  `{ h="\${CIELON_CLOUD_HOME:-$HOME}"; r="$h/.cielon-app/repair-engine"; ` +
  `dd="\${CIELON_CLOUD_UNIT_DIR:-/etc/systemd/system}/${CLOUD_UNIT_NAME}.d"; c=0; ` +
  `t="$(mktemp)" && printf %s '${btoa(REPAIR_ENGINE_SCRIPT)}' | base64 -d >"$t" && ` +
  `{ cmp -s "$t" "$r" || install -m 0700 "$t" "$r"; } && ` +
  `printf '[Service]\\nExecStartPre=-%s\\n' "$r" >"$t" && ` +
  `{ cmp -s "$t" "$dd/repair-engine.conf" || { sudo mkdir -p "$dd" && sudo install -m 0644 "$t" "$dd/repair-engine.conf" && c=1; }; } && ` +
  `printf '[Service]\\nOOMPolicy=continue\\n' >"$t" && ` +
  `{ cmp -s "$t" "$dd/oom-policy.conf" || { sudo mkdir -p "$dd" && sudo install -m 0644 "$t" "$dd/oom-policy.conf" && c=1; }; } && ` +
  `{ [ "$c" = 0 ] || sudo systemctl daemon-reload; }; ` +
  `rm -f "$t"; } >/dev/null 2>&1 || true`;

export const CLOUD_INSTALL_SCRIPT = `#!/bin/sh
# Cielon Cloud engine installer (edge/src/cloud/install-script.ts).
# POSIX sh, idempotent, provider-neutral.
set -eu

: "\${ZERON_RUNNER_ENROLL:?ZERON_RUNNER_ENROLL is required}"
: "\${CIELON_EDGE_URL:?CIELON_EDGE_URL is required}"

run_user="$(id -un)"
home="\${CIELON_CLOUD_HOME:-$HOME}"
unit_dir="\${CIELON_CLOUD_UNIT_DIR:-/etc/systemd/system}"
data="$home/.cielon-app"
app="$data/app"
unit="$unit_dir/${CLOUD_UNIT_NAME}"

# Everything this script writes is private to the sandbox user.
umask 077
mkdir -p "$app"

# One installer at a time: a retried step may overlap a still-running one.
exec 9>"$data/.cloud-install.lock"
flock 9

case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *) echo "cielon cloud install: unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac

restart=0
# Fast path for pre-baked VM images: boot immediately on the baked engine
# without blocking startup on a network release check or tarball download
# (the background updater handles non-urgent updates asynchronously).
if [ "\${CIELON_USE_BAKED:-0}" = 1 ] && [ -x "$app/current/cielon" ] && [ -f "$app/current/cielon-engine" ]; then
  dest="$(readlink -f "$app/current")"
  ver="$(basename "$dest")"
  echo "cielon $ver ready (baked)"
else
  # (No pipefail in POSIX sh: a failed fetch yields an empty version, refused below.)
  ver="$(curl -fsSL --retry 3 --max-time 30 "$CIELON_EDGE_URL/releases/latest.txt" | tr -d '[:space:]')"
  case "$ver" in
    "" | *[!A-Za-z0-9._+-]*) echo "cielon cloud install: bad release version '$ver'" >&2; exit 1 ;;
  esac

  dest="$app/$ver"
  # (Whole, its cielon-engine too: \`cielon headless\` runs it, and installs
  # made before 2026-11-15 left it out.)
  if [ -x "$dest/cielon" ] && [ -f "$dest/cielon-engine" ]; then
    echo "cielon $ver already installed"
  else
    tmp="$(mktemp -d "$data/.download.XXXXXX")"
    trap 'rm -rf "$tmp"' EXIT
    # Prefer the lean headless-only engine tarball (~30 MB) when available on
    # the feed, falling back transparently to the full Linux release tarball.
    # A stalled connection is dropped and redialed (curl retries the timeout):
    # without a floor one bad connection trickled for good, holding the lock
    # every retried install then queued behind.
    if ! curl -fsSL --connect-timeout 10 --speed-limit 1048576 --speed-time 15 \\
      -o "$tmp/cielon.tar.gz" "$CIELON_EDGE_URL/releases/cielon-engine-$ver-linux-$arch.tar.gz" 2>/dev/null; then
      rm -f "$tmp/cielon.tar.gz"
      curl -fsSL --retry 3 --connect-timeout 15 --speed-limit 1048576 --speed-time 15 \\
        -o "$tmp/cielon.tar.gz" "$CIELON_EDGE_URL/releases/cielon-$ver-linux-$arch.tar.gz"
    fi
    mkdir "$tmp/unpacked"
    tar -xzf "$tmp/cielon.tar.gz" -C "$tmp/unpacked" --strip-components=1
    # Probe before switching: a binary that cannot start must not replace one that can.
    "$tmp/unpacked/cielon" --version >/dev/null
    # Strip desktop-only files when unpacking a full desktop tarball on Cloud:
    # keep cielon-engine and point cielon -> cielon-engine so disk snapshots
    # and lazy hydration never haul the ~190 MB desktop UI binary.
    if [ -x "$tmp/unpacked/cielon-engine" ] && [ ! -L "$tmp/unpacked/cielon" ]; then
      rm -rf "$tmp/unpacked/ui" "$tmp/unpacked/plugins-builtin" "$tmp/unpacked/licenses/fonts" \\
        "$tmp/unpacked/cielon.desktop" "$tmp/unpacked/cielon.png" \\
        "$tmp/unpacked/zgx-package" "$tmp/unpacked/package-manifest.json" "$tmp/unpacked/install.sh"
      ln -sfn cielon-engine "$tmp/unpacked/cielon"
    fi
    rm -rf "$dest"
    mv "$tmp/unpacked" "$dest"
  fi
  if [ "$(readlink "$app/current" 2>/dev/null || true)" != "$dest" ]; then
    ln -sfn "$dest" "$app/current"
    restart=1
  fi
fi

# EnvironmentFile for the unit (0600: it holds the one-time enrollment
# code): the session's identity and project, exactly as provisioned.
put() { if [ -n "$2" ]; then printf '%s=%s\\n' "$1" "$2"; fi; }
env_new="$(mktemp "$data/.env.XXXXXX")"
{
  put ZERON_RUNNER_ENROLL "$ZERON_RUNNER_ENROLL"
  put CIELON_EDGE_URL "$CIELON_EDGE_URL"
  printf 'ZERON_DEVICE_NAME="%s"\\n' "\${ZERON_DEVICE_NAME:-Cloud session}"
  put ZERON_DEVICE_PLATFORM "\${ZERON_DEVICE_PLATFORM:-cloud}"
  put ZERON_CLOUD_ACCOUNT "\${ZERON_CLOUD_ACCOUNT:-}"
  put ZERON_CLOUD_CHAT "\${ZERON_CLOUD_CHAT:-}"
  put ZERON_CLOUD_REPO "\${ZERON_CLOUD_REPO:-}"
  put ZERON_CLOUD_PATH "\${ZERON_CLOUD_PATH:-}"
  put ZERON_CLOUD_BRANCH "\${ZERON_CLOUD_BRANCH:-}"
  put ZERON_CLOUD_REPO_MIRROR_URL "\${ZERON_CLOUD_REPO_MIRROR_URL:-}"
  put ZERON_AUTO_UPDATE 1
  put HOME "$home"
} >"$env_new"
chmod 600 "$env_new"
if cmp -s "$env_new" "$data/env"; then
  rm -f "$env_new"
else
  mv -f "$env_new" "$data/env"
  restart=1
fi

unit_changed=0
unit_new="$(mktemp "$data/.unit.XXXXXX")"
cat >"$unit_new" <<UNIT
[Unit]
Description=Cielon Cloud engine
StartLimitIntervalSec=0

[Service]
User=$run_user
WorkingDirectory=$home
Environment=HOME=$home
EnvironmentFile=$data/env
ExecStart=$app/current/cielon headless
Restart=always
RestartSec=1
# A program an agent runs that the kernel kills for memory dies alone: the
# engine (and every chat on the machine) carries on. systemd's default stops
# the whole unit, so one runaway build or test restarted the engine.
OOMPolicy=continue

[Install]
WantedBy=multi-user.target
UNIT
if sudo cmp -s "$unit_new" "$unit"; then
  rm -f "$unit_new"
else
  sudo install -m 0644 "$unit_new" "$unit"
  rm -f "$unit_new"
  restart=1
  unit_changed=1
fi

boot_new="$(mktemp "$data/.unit.XXXXXX")"
cat >"$boot_new" <<UNIT
${CLOUD_BOOT_UNIT}UNIT
if sudo cmp -s "$boot_new" "$unit_dir/${CLOUD_BOOT_UNIT_NAME}"; then
  rm -f "$boot_new"
else
  sudo install -m 0644 "$boot_new" "$unit_dir/${CLOUD_BOOT_UNIT_NAME}"
  rm -f "$boot_new"
  unit_changed=1
fi

# A cielon-engine an update leaves out is put back before each start.
r="$data/repair-engine"
dd="$unit_dir/${CLOUD_UNIT_NAME}.d"
t="$(mktemp)" && printf %s '${btoa(REPAIR_ENGINE_SCRIPT)}' | base64 -d >"$t" && {
  cmp -s "$t" "$r" || install -m 0700 "$t" "$r"
  printf '[Service]\\nExecStartPre=-%s\\n' "$r" >"$t"
  cmp -s "$t" "$dd/repair-engine.conf" || { sudo mkdir -p "$dd" && sudo install -m 0644 "$t" "$dd/repair-engine.conf" && unit_changed=1; }
  printf '[Service]\\nOOMPolicy=continue\\n' >"$t"
  cmp -s "$t" "$dd/oom-policy.conf" || { sudo mkdir -p "$dd" && sudo install -m 0644 "$t" "$dd/oom-policy.conf" && unit_changed=1; }
} >/dev/null 2>&1 || true
rm -f "$t"
if [ "$unit_changed" = 1 ]; then
  sudo systemctl daemon-reload
fi
sudo systemctl enable ${CLOUD_UNIT_NAME} ${CLOUD_BOOT_UNIT_NAME} >/dev/null
sudo systemctl start ${CLOUD_BOOT_UNIT_NAME}
if [ "$restart" = 1 ]; then
  sudo systemctl restart ${CLOUD_UNIT_NAME}
else
  sudo systemctl start ${CLOUD_UNIT_NAME}
fi
echo "cielon cloud: $ver ready"
`;

const ENROLL_RE = /^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/;
const ORIGIN_RE = /^https?:\/\/[A-Za-z0-9.-]+(:\d{1,5})?$/;
const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const REPO_RE = /^https:\/\/[A-Za-z0-9.-]+(\/[A-Za-z0-9._-]+)+$/;
const PATH_RE = /^\/[A-Za-z0-9._\/-]{1,255}$/;
const BRANCH_RE = /^[A-Za-z0-9._\/-]{1,200}$/;
const MIRROR_RE = /^https?:\/\/[A-Za-z0-9._/:%{}-]{1,512}$/;

export const isEdgeOrigin = (value: string): boolean => ORIGIN_RE.test(value);
export const isRepoUrl = (value: string): boolean => REPO_RE.test(value) && !value.includes("..");
export const isCheckoutPath = (value: string): boolean => PATH_RE.test(value) && !value.split("/").includes("..");
export const isBranch = (value: string): boolean => BRANCH_RE.test(value) && !value.includes("..");
export const isMirrorUrl = (value: string): boolean => MIRROR_RE.test(value) && !value.includes("..");

export interface SessionEnv {
  readonly ZERON_RUNNER_ENROLL: string;
  readonly CIELON_EDGE_URL: string;
  readonly ZERON_DEVICE_NAME: string;
  readonly ZERON_DEVICE_PLATFORM: string;
  readonly ZERON_CLOUD_ACCOUNT: string;
  readonly ZERON_CLOUD_CHAT: string;
  readonly ZERON_CLOUD_REPO: string;
  readonly ZERON_CLOUD_PATH: string;
  readonly ZERON_CLOUD_BRANCH: string;
  readonly ZERON_CLOUD_REPO_MIRROR_URL?: string;
}

type RequiredSessionEnvKey = Exclude<keyof SessionEnv, "ZERON_CLOUD_REPO_MIRROR_URL">;

const CHECKS: Record<RequiredSessionEnvKey, (v: string) => boolean> = {
  ZERON_RUNNER_ENROLL: (v) => ENROLL_RE.test(v),
  CIELON_EDGE_URL: isEdgeOrigin,
  ZERON_DEVICE_NAME: (v) => /^[A-Za-z0-9 ._-]{1,64}$/.test(v),
  ZERON_DEVICE_PLATFORM: (v) => ID_RE.test(v),
  ZERON_CLOUD_ACCOUNT: (v) => ID_RE.test(v),
  ZERON_CLOUD_CHAT: (v) => ID_RE.test(v),
  ZERON_CLOUD_REPO: isRepoUrl,
  ZERON_CLOUD_PATH: isCheckoutPath,
  ZERON_CLOUD_BRANCH: isBranch
};

const validateSessionEnv = (env: SessionEnv): void => {
  for (const name of Object.keys(CHECKS) as RequiredSessionEnvKey[]) {
    if (!CHECKS[name](env[name])) throw new Error(`bad ${name}`);
  }
  if (env.ZERON_CLOUD_REPO_MIRROR_URL !== undefined && env.ZERON_CLOUD_REPO_MIRROR_URL !== "") {
    if (!isMirrorUrl(env.ZERON_CLOUD_REPO_MIRROR_URL)) throw new Error("bad ZERON_CLOUD_REPO_MIRROR_URL");
  }
};

/** Render a validated systemd EnvironmentFile body for baked-image fast bootstrap. */
export const renderSessionEnvFile = (env: SessionEnv, home = "/home/user"): string => {
  validateSessionEnv(env);
  if (!isCheckoutPath(home)) throw new Error("bad HOME");
  const lines = [
    `ZERON_RUNNER_ENROLL=${env.ZERON_RUNNER_ENROLL}`,
    `CIELON_EDGE_URL=${env.CIELON_EDGE_URL}`,
    `ZERON_DEVICE_NAME="${env.ZERON_DEVICE_NAME}"`,
    `ZERON_DEVICE_PLATFORM=${env.ZERON_DEVICE_PLATFORM}`,
    `ZERON_CLOUD_ACCOUNT=${env.ZERON_CLOUD_ACCOUNT}`,
    `ZERON_CLOUD_CHAT=${env.ZERON_CLOUD_CHAT}`,
    `ZERON_CLOUD_REPO=${env.ZERON_CLOUD_REPO}`,
    `ZERON_CLOUD_PATH=${env.ZERON_CLOUD_PATH}`,
    `ZERON_CLOUD_BRANCH=${env.ZERON_CLOUD_BRANCH}`
  ];
  if (env.ZERON_CLOUD_REPO_MIRROR_URL) {
    lines.push(`ZERON_CLOUD_REPO_MIRROR_URL=${env.ZERON_CLOUD_REPO_MIRROR_URL}`);
  }
  lines.push("ZERON_AUTO_UPDATE=1", `HOME=${home}`);
  return `${lines.join("\n")}\n`;
};

export const installCommand = (env: SessionEnv, options?: { readonly useBaked?: boolean }): string => {
  validateSessionEnv(env);
  const assignments = (Object.keys(CHECKS) as RequiredSessionEnvKey[]).map((name) => `${name}='${env[name]}'`);
  if (env.ZERON_CLOUD_REPO_MIRROR_URL) {
    assignments.push(`ZERON_CLOUD_REPO_MIRROR_URL='${env.ZERON_CLOUD_REPO_MIRROR_URL}'`);
  }
  if (options?.useBaked) {
    assignments.push("CIELON_USE_BAKED='1'");
  }
  const script = btoa(CLOUD_INSTALL_SCRIPT);
  return (
    `f="$(mktemp)" && printf %s '${script}' | base64 -d >"$f" && ` +
    `{ ${assignments.join(" ")} sh "$f"; rc=$?; rm -f "$f"; exit $rc; }`
  );
};

export const RESTART_ENGINE_COMMAND = `sudo systemctl restart ${CLOUD_UNIT_NAME}`;

export const START_ENGINE_COMMAND =
  `${ENSURE_REPAIR}; ` +
  `sudo systemctl start --no-block ${CLOUD_UNIT_NAME} || ` +
  `{ sudo systemctl daemon-reload; sudo systemctl start --no-block ${CLOUD_UNIT_NAME}; }`;

export const QUIESCE_ENGINE_COMMAND = `"$HOME/.cielon-app/app/current/cielon" quiesce`;
export const QUIESCE_BUSY_EXIT = 75;

export const STOP_ENGINE_COMMAND = [
  `d="\${CIELON_CLOUD_UNIT_DIR:-/etc/systemd/system}"`,
  `if [ -f "$d/${CLOUD_UNIT_NAME}" ] && t="$(mktemp)"; then`,
  `  if awk '/^After=network-online.target$/||/^Wants=network-online.target$/||/^StartLimitIntervalSec=/{next} ` +
    `/^RestartSec=5$/{print "RestartSec=1";next} {print} /^Description=(Zeron|Cielon) Cloud engine$/{print "StartLimitIntervalSec=0"}' ` +
    `"$d/${CLOUD_UNIT_NAME}" >"$t" && grep -q '^ExecStart=' "$t"; then`,
  `    cmp -s "$t" "$d/${CLOUD_UNIT_NAME}" || sudo install -m 0644 "$t" "$d/${CLOUD_UNIT_NAME}"`,
  `  fi`,
  `  printf '%s' '${CLOUD_BOOT_UNIT}' >"$t"`,
  `  cmp -s "$t" "$d/${CLOUD_BOOT_UNIT_NAME}" || sudo install -m 0644 "$t" "$d/${CLOUD_BOOT_UNIT_NAME}"`,
  `  rm -f "$t"`,
  `  sudo systemctl daemon-reload`,
  `  sudo systemctl enable ${CLOUD_BOOT_UNIT_NAME} >/dev/null 2>&1`,
  `  sudo systemctl start ${CLOUD_BOOT_UNIT_NAME}`,
  `fi`,
  `sudo systemctl stop ${CLOUD_UNIT_NAME}`,
  `s=$?`,
  `sync`,
  `exit $s`
].join("\n");
