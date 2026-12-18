#!/usr/bin/env bash
# Bake a fast, pre-warmed `cielon-cloud-base` GCE image with:
#   - Lean headless Cielon engine (no desktop GUI/UI bloat)
#   - Pre-installed agent CLIs (Claude Code, Codex, OpenCode, Pi)
#   - Early systemd bootstrap unit (`cielon-gcp-bootstrap.service`) that reads
#     instance metadata directly after `network.target` (plus metadata long-poll
#     support for Warm Standby Pool VMs) instead of waiting on cloud-init or
#     google-startup-scripts.service
#   - Trimmed Ubuntu 24.04 boot services (snapd, cloud-init, apt-daily, fwupd,
#     multipathd, ModemManager, systemd-networkd-wait-online masked/disabled)
#
# Usage:
#   ./scripts/gcp-bake-image.sh <GCP_PROJECT_ID> <EDGE_URL>
#
# Optional env vars:
#   GCP_REGION=us-west1
#   GCP_ZONE=us-west1-b
#   GCP_SUBNETWORK=cielon-cloud-subnet
#   GCP_IMAGE_FAMILY=cielon-cloud-base
#   GCP_BUILDER_MACHINE=n4-standard-4   (or e2-standard-4 / c3-standard-4)
#   GCP_BUILDER_DISK_TYPE=hyperdisk-balanced (auto-matched to machine family)
#   GCP_BAKE_AGENTS="claude,codex,opencode,pi"

set -euo pipefail

PROJECT_ID="${1:-${GCP_PROJECT_ID:-}}"
EDGE_URL="${2:-${ZERON_EDGE_URL:-}}"
REGION="${GCP_REGION:-us-west1}"
ZONE="${GCP_ZONE:-us-west1-b}"
SUBNET="${GCP_SUBNETWORK:-cielon-cloud-subnet}"
IMAGE_FAMILY="${GCP_IMAGE_FAMILY:-cielon-cloud-base}"
BUILDER_MACHINE="${GCP_BUILDER_MACHINE:-e2-standard-4}"
if [[ -n "${GCP_BUILDER_DISK_TYPE:-}" ]]; then
  BUILDER_DISK_TYPE="$GCP_BUILDER_DISK_TYPE"
elif [[ "$BUILDER_MACHINE" == n4-* || "$BUILDER_MACHINE" == c3-* || "$BUILDER_MACHINE" == c4-* ]]; then
  BUILDER_DISK_TYPE="hyperdisk-balanced"
else
  BUILDER_DISK_TYPE="pd-ssd"
fi
BAKE_AGENTS="${GCP_BAKE_AGENTS:-claude,codex,opencode,pi}"
BASE_IMAGE_FAMILY="ubuntu-2404-lts-amd64"
BASE_IMAGE_PROJECT="ubuntu-os-cloud"

if [[ -z "$PROJECT_ID" || -z "$EDGE_URL" ]]; then
  echo "Usage: $0 <GCP_PROJECT_ID> <EDGE_URL>" >&2
  exit 1
fi

STAMP="$(date -u +%Y%m%d-%H%M%S)"
BUILDER="cielon-img-builder-${STAMP}"
IMAGE_NAME="${IMAGE_FAMILY}-${STAMP}"
STARTUP_FILE="$(mktemp)"

cleanup() {
  rm -f "$STARTUP_FILE"
  gcloud compute instances delete "$BUILDER" --zone="$ZONE" --project="$PROJECT_ID" --quiet >/dev/null 2>&1 || true
}
trap cleanup EXIT

cat >"$STARTUP_FILE" <<EOF
#!/bin/sh
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends \\
  curl ca-certificates git tar unzip jq ripgrep build-essential pkg-config \\
  libssl-dev libasound2t64 python3 python3-pip >/dev/null

# Install GitHub CLI (gh) and Node.js 22 LTS
curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg | dd of=/usr/share/keyrings/githubcli-archive-keyring.gpg >/dev/null 2>&1
chmod go+r /usr/share/keyrings/githubcli-archive-keyring.gpg
echo "deb [arch=\$(dpkg --print-architecture) signed-by=/usr/share/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" >/etc/apt/sources.list.d/github-cli.list
curl -fsSL https://deb.nodesource.com/setup_22.x | bash - >/dev/null
apt-get install -y -qq --no-install-recommends gh nodejs >/dev/null

# Pre-create the non-root sandbox user
if ! id -u user >/dev/null 2>&1; then useradd -m -s /bin/bash user; fi
mkdir -p /etc/sudoers.d
printf 'user ALL=(ALL) NOPASSWD:ALL\\n' >/etc/sudoers.d/cielon-user
chmod 0440 /etc/sudoers.d/cielon-user

# Pre-populate lean Cielon engine binaries (no identity)
VER="\$(curl -fsSL "${EDGE_URL%/}/releases/latest.txt" | tr -d '[:space:]')"
su - user -c "mkdir -p /home/user/.cielon-app/app/\$VER"
if ! curl -fsSL "${EDGE_URL%/}/releases/cielon-engine-\$VER-linux-x86_64.tar.gz" -o /tmp/cielon.tar.gz 2>/dev/null; then
  rm -f /tmp/cielon.tar.gz
  curl -fsSL "${EDGE_URL%/}/releases/cielon-\$VER-linux-x86_64.tar.gz" -o /tmp/cielon.tar.gz
fi
tar -xzf /tmp/cielon.tar.gz -C "/home/user/.cielon-app/app/\$VER" --strip-components=1
rm -f /tmp/cielon.tar.gz
# Strip desktop-only files when baking from a full desktop tarball.
if [ -x "/home/user/.cielon-app/app/\$VER/cielon-engine" ] && [ ! -L "/home/user/.cielon-app/app/\$VER/cielon" ]; then
  rm -rf "/home/user/.cielon-app/app/\$VER/ui" \\
    "/home/user/.cielon-app/app/\$VER/plugins-builtin" \\
    "/home/user/.cielon-app/app/\$VER/licenses/fonts" \\
    "/home/user/.cielon-app/app/\$VER/cielon.desktop" \\
    "/home/user/.cielon-app/app/\$VER/cielon.png" \\
    "/home/user/.cielon-app/app/\$VER/zgx-package" \\
    "/home/user/.cielon-app/app/\$VER/package-manifest.json" \\
    "/home/user/.cielon-app/app/\$VER/install.sh"
  ln -sfn cielon-engine "/home/user/.cielon-app/app/\$VER/cielon"
fi
chown -R user:user /home/user/.cielon-app
su - user -c "/home/user/.cielon-app/app/\$VER/cielon --version >/dev/null"
su - user -c "ln -sfn /home/user/.cielon-app/app/\$VER /home/user/.cielon-app/app/current"

# Pre-bake common agent CLIs so first runs don't stall on 15-60s CLI installs.
# Non-core CLIs are best-effort so a flaky upstream mirror never fails an image bake.
for agent in \$(printf '%s' "${BAKE_AGENTS}" | tr ',' ' '); do
  case "\$agent" in
    claude)
      su - user -c 'curl -fsSL https://claude.ai/install.sh | bash' || true
      ;;
    codex)
      npm install -g @openai/codex >/dev/null 2>&1 || true
      ;;
    opencode)
      su - user -c 'curl -fsSL https://opencode.ai/install | bash' || npm install -g @opencode/cli >/dev/null 2>&1 || true
      ;;
    pi)
      npm install -g --ignore-scripts @earendil-works/pi-coding-agent >/dev/null 2>&1 || true
      ;;
  esac
done

# Pre-bake the systemd units so new VMs start the engine without daemon-reload.
cat >/etc/systemd/system/cielon-cloud.service <<'UNIT'
[Unit]
Description=Cielon Cloud engine
StartLimitIntervalSec=0

[Service]
User=user
WorkingDirectory=/home/user
Environment=HOME=/home/user
Environment=PATH=/home/user/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
EnvironmentFile=/home/user/.cielon-app/env
ExecStart=/home/user/.cielon-app/app/current/cielon headless
Restart=always
RestartSec=1
OOMPolicy=continue

[Install]
WantedBy=multi-user.target
UNIT

cat >/etc/systemd/system/cielon-cloud-boot.service <<'UNIT'
[Unit]
Description=Start the Cielon Cloud engine when the machine comes back

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/bin/systemctl start --no-block cielon-cloud.service

[Install]
WantedBy=multi-user.target
UNIT

mkdir -p /etc/systemd/system/cielon-cloud.service.d
printf '[Service]\\nOOMPolicy=continue\\n' >/etc/systemd/system/cielon-cloud.service.d/oom-policy.conf

# Fast early-boot GCE bootstrap script: reads instance metadata directly right
# after network.target (skipping google-startup-scripts.service, apt checks,
# release download, and daemon-reload) and supports warm standby pool claiming
# via GCE metadata long-poll (`?wait_for_change=true`).
cat >/usr/local/bin/cielon-gcp-bootstrap <<'BOOT'
#!/bin/sh
set -eu
DATA=/home/user/.cielon-app
MARKER="\$DATA/.gcp-bootstrapped"
META="http://169.254.169.254/computeMetadata/v1/instance/attributes"

if [ -f "\$MARKER" ]; then
  # Already provisioned: make sure the engine unit is running on cold boot.
  systemctl start --no-block cielon-cloud.service || true
  exit 0
fi

fetch_attr() {
  curl -fsS --connect-timeout 2 --max-time 5 -H "Metadata-Flavor: Google" "\$META/\$1" 2>/dev/null
}

# Wait briefly for DHCP + GCE metadata server to respond (usually <200ms).
i=0
while [ "\$i" -lt 40 ]; do
  if curl -fsS --connect-timeout 1 --max-time 2 -H "Metadata-Flavor: Google" "http://169.254.169.254/computeMetadata/v1/instance/name" >/dev/null 2>&1; then
    break
  fi
  i=\$((i + 1))
  sleep 0.25
done

# 1. Direct session boot: `cielon-session-env` carries base64-encoded KEY=VALUE lines.
PAYLOAD="\$(fetch_attr cielon-session-env || true)"

# 2. Warm standby pool mode: block on GCE metadata long-poll until claimed.
if [ -z "\$PAYLOAD" ] && [ "\$(fetch_attr cielon-pool-wait || true)" = "1" ]; then
  while [ -z "\$PAYLOAD" ]; do
    PAYLOAD="\$(fetch_attr cielon-claim || true)"
    if [ -n "\$PAYLOAD" ]; then
      break
    fi
    # Blocks inside GCE metadata server with 0% CPU until any attribute updates.
    curl -fsS --connect-timeout 5 --max-time 65 -H "Metadata-Flavor: Google" \\
      "\$META/?recursive=false&wait_for_change=true&timeout_sec=60" >/dev/null 2>&1 || sleep 1
  done
fi

# 3. Legacy startup-script-only fallback: nothing for early bootstrap to do.
if [ -z "\$PAYLOAD" ]; then
  exit 0
fi

install -d -o user -g user -m 0700 "\$DATA"
TMP="\$(mktemp "\$DATA/.env.XXXXXX")"
printf '%s' "\$PAYLOAD" | base64 -d >"\$TMP"
chown user:user "\$TMP"
chmod 0600 "\$TMP"
mv -f "\$TMP" "\$DATA/env"
touch "\$MARKER"
chown user:user "\$MARKER"
systemctl enable cielon-cloud.service cielon-cloud-boot.service >/dev/null 2>&1 || true
systemctl start --no-block cielon-cloud.service
BOOT
chmod 0755 /usr/local/bin/cielon-gcp-bootstrap

cat >/etc/systemd/system/cielon-gcp-bootstrap.service <<'UNIT'
[Unit]
Description=Cielon Cloud early GCE metadata bootstrap
After=systemd-networkd.service network.target

[Service]
Type=simple
ExecStart=/usr/local/bin/cielon-gcp-bootstrap
Restart=on-failure
RestartSec=1

[Install]
WantedBy=multi-user.target
UNIT

systemctl daemon-reload
systemctl enable cielon-gcp-bootstrap.service cielon-cloud-boot.service >/dev/null

# Replace MAC-pinned cloud-init netplan with a generic GCE DHCP config so
# cloud-init can be safely disabled on booted clones without breaking DHCP.
rm -f /etc/netplan/50-cloud-init.yaml
cat >/etc/netplan/01-cielon-dhcp.yaml <<'NETPLAN'
network:
  version: 2
  renderer: networkd
  ethernets:
    gce-default:
      match:
        name: "e*"
      dhcp4: true
      dhcp4-overrides:
        use-mtu: true
NETPLAN
chmod 0600 /etc/netplan/01-cielon-dhcp.yaml
netplan generate

# Trim slow Ubuntu boot services (typically saves 8-18s on every cold boot).
touch /etc/cloud/cloud-init.disabled
for svc in \\
  snapd.service snapd.socket snapd.seeded.service \\
  systemd-networkd-wait-online.service \\
  apt-daily.service apt-daily.timer \\
  apt-daily-upgrade.service apt-daily-upgrade.timer \\
  unattended-upgrades.service \\
  fwupd.service multipathd.service ModemManager.service \\
  cloud-init-local.service cloud-init.service cloud-config.service cloud-final.service; do
  systemctl disable "\$svc" >/dev/null 2>&1 || true
  systemctl mask "\$svc" >/dev/null 2>&1 || true
done

# Clean temporary caches and shut down cleanly so the builder disk can be imaged.
apt-get clean
rm -rf /var/lib/apt/lists/* /tmp/*
sync
poweroff
EOF

echo "==> Launching temporary builder VM (${BUILDER}) in ${ZONE} (${BUILDER_MACHINE}, ${BUILDER_DISK_TYPE})"
gcloud compute instances create "$BUILDER" \
  --project="$PROJECT_ID" \
  --zone="$ZONE" \
  --machine-type="$BUILDER_MACHINE" \
  --subnet="$SUBNET" \
  --no-address \
  --no-service-account \
  --no-scopes \
  --tags=cielon-sandbox \
  --shielded-secure-boot \
  --shielded-vtpm \
  --shielded-integrity-monitoring \
  --image-family="$BASE_IMAGE_FAMILY" \
  --image-project="$BASE_IMAGE_PROJECT" \
  --boot-disk-size=50GB \
  --boot-disk-type="$BUILDER_DISK_TYPE" \
  --metadata="block-project-ssh-keys=TRUE,enable-oslogin=FALSE" \
  --metadata-from-file="startup-script=${STARTUP_FILE}"

echo "==> Waiting for builder VM to finish baking and power off..."
for _ in $(seq 1 120); do
  STATUS="$(gcloud compute instances describe "$BUILDER" --zone="$ZONE" --project="$PROJECT_ID" --format='value(status)')"
  if [[ "$STATUS" == "TERMINATED" ]]; then
    break
  fi
  sleep 5
done

STATUS="$(gcloud compute instances describe "$BUILDER" --zone="$ZONE" --project="$PROJECT_ID" --format='value(status)')"
if [[ "$STATUS" != "TERMINATED" ]]; then
  echo "Builder VM did not terminate cleanly (status: ${STATUS}). Check serial console output." >&2
  exit 1
fi

echo "==> Creating GCE image ${IMAGE_NAME} (family: ${IMAGE_FAMILY})"
gcloud compute images create "$IMAGE_NAME" \
  --project="$PROJECT_ID" \
  --family="$IMAGE_FAMILY" \
  --source-disk="$BUILDER" \
  --source-disk-zone="$ZONE"

echo ""
echo "Done! Set this in edge/wrangler.selfhost.jsonc vars:"
echo "  \"GCP_IMAGE\": \"family/${IMAGE_FAMILY}\""
