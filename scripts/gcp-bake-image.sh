#!/usr/bin/env bash
# Optional: Bake a warm `cielon-cloud-base` GCE image with Cielon + common dev
# tools pre-installed so new Cloud sandboxes boot in ~15-20s instead of ~60s.
#
# Usage:
#   ./scripts/gcp-bake-image.sh <GCP_PROJECT_ID> <EDGE_URL>
#
# Example:
#   ./scripts/gcp-bake-image.sh my-cielon-proj https://zeron-edge.your-subdomain.workers.dev

set -euo pipefail

PROJECT_ID="${1:-${GCP_PROJECT_ID:-}}"
EDGE_URL="${2:-${ZERON_EDGE_URL:-}}"
REGION="${GCP_REGION:-us-west1}"
ZONE="${GCP_ZONE:-us-west1-b}"
SUBNET="${GCP_SUBNETWORK:-cielon-cloud-subnet}"
IMAGE_FAMILY="${GCP_IMAGE_FAMILY:-cielon-cloud-base}"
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
apt-get install -y -qq --no-install-recommends curl ca-certificates git tar unzip jq ripgrep build-essential pkg-config libssl-dev libasound2t64 python3 python3-pip >/dev/null

# Install GitHub CLI (gh) and Node.js 22 LTS
curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg | dd of=/usr/share/keyrings/githubcli-archive-keyring.gpg >/dev/null 2>&1
chmod go+r /usr/share/keyrings/githubcli-archive-keyring.gpg
echo "deb [arch=\$(dpkg --print-architecture) signed-by=/usr/share/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" >/etc/apt/sources.list.d/github-cli.list
curl -fsSL https://deb.nodesource.com/setup_22.x | bash - >/dev/null
apt-get install -y -qq --no-install-recommends gh nodejs >/dev/null

# Pre-create the non-root sandbox user and pre-populate Cielon binaries (no identity)
if ! id -u user >/dev/null 2>&1; then useradd -m -s /bin/bash user; fi
mkdir -p /etc/sudoers.d
printf 'user ALL=(ALL) NOPASSWD:ALL\n' >/etc/sudoers.d/cielon-user
chmod 0440 /etc/sudoers.d/cielon-user

VER="\$(curl -fsSL "${EDGE_URL%/}/releases/latest.txt" | tr -d '[:space:]')"
su - user -c "mkdir -p /home/user/.cielon-app/app/\$VER"
curl -fsSL "${EDGE_URL%/}/releases/cielon-\$VER-linux-x86_64.tar.gz" -o /tmp/cielon.tar.gz
tar -xzf /tmp/cielon.tar.gz -C "/home/user/.cielon-app/app/\$VER" --strip-components=1
rm -f /tmp/cielon.tar.gz
chown -R user:user /home/user/.cielon-app
su - user -c "/home/user/.cielon-app/app/\$VER/cielon --version >/dev/null"
su - user -c "ln -sfn /home/user/.cielon-app/app/\$VER /home/user/.cielon-app/app/current"

# Clean temporary caches and shut down cleanly so the builder disk can be imaged
apt-get clean
rm -rf /var/lib/apt/lists/* /tmp/*
sync
poweroff
EOF

echo "==> Launching temporary builder VM (${BUILDER}) in ${ZONE}"
gcloud compute instances create "$BUILDER" \
  --project="$PROJECT_ID" \
  --zone="$ZONE" \
  --machine-type=e2-standard-4 \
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
  --boot-disk-type=pd-balanced \
  --metadata="block-project-ssh-keys=TRUE,enable-oslogin=FALSE" \
  --metadata-from-file="startup-script=${STARTUP_FILE}"

echo "==> Waiting for builder VM to finish baking and power off..."
for _ in $(seq 1 90); do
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
