#!/usr/bin/env bash
# Provision a locked-down KVM-enabled GCP Firecracker microVM host inside
# `cielon-cloud-vpc` (`SANDBOX_PROVIDER="gcp-microvm"`).
#
# Defaults:
#   - Compute: n2-standard-16 with nested virtualization (`enable-vmx` license)
#     and 2x375 GB Local SSD NVMe for O(1) LVM dm-thin rootfs clones & RAM snapshots.
#     (Set GCP_MICROVM_HOST_MACHINE=c3-standard-192-metal for bare-metal production.)
#   - Network: Zero public IP, zero inbound firewall holes; Cloudflare Workers reach
#     the host privately via Cloudflare Tunnel (`cloudflared`) + HMAC-SHA256 signing.
#
# Usage:
#   ./scripts/gcp-microvm-setup.sh <GCP_PROJECT_ID> <EDGE_URL> [CLOUDFLARE_TUNNEL_TOKEN]
#
# Optional env vars:
#   GCP_REGION=us-west1
#   GCP_ZONE=us-west1-b
#   GCP_SUBNETWORK=cielon-cloud-subnet
#   GCP_MICROVM_HOST_NAME=cielon-microvm-host-1
#   GCP_MICROVM_HOST_MACHINE=n2-standard-16   (or n2-standard-32 / c3-standard-192-metal)
#   GCP_MICROVM_LOCAL_SSDS=2                  (375 GB NVMe each; 0 on bare-metal if desired)
#   FIRECRACKER_VERSION=v1.10.1
#   GCP_MICROVM_AUTH_SECRET=<hex>             (auto-generated if omitted)

set -euo pipefail

PROJECT_ID="${1:-${GCP_PROJECT_ID:-}}"
EDGE_URL="${2:-${ZERON_EDGE_URL:-}}"
TUNNEL_TOKEN="${3:-${CLOUDFLARE_TUNNEL_TOKEN:-}}"

REGION="${GCP_REGION:-us-west1}"
ZONE="${GCP_ZONE:-us-west1-b}"
SUBNET="${GCP_SUBNETWORK:-cielon-cloud-subnet}"
HOST_NAME="${GCP_MICROVM_HOST_NAME:-cielon-microvm-host-1}"
HOST_MACHINE="${GCP_MICROVM_HOST_MACHINE:-n2-standard-16}"
LOCAL_SSDS="${GCP_MICROVM_LOCAL_SSDS:-2}"
FC_VERSION="${FIRECRACKER_VERSION:-v1.10.1}"
KVM_IMAGE="cielon-kvm-host-ubuntu-2404"
AUTH_SECRET="${GCP_MICROVM_AUTH_SECRET:-$(openssl rand -hex 32)}"

if [[ -z "$PROJECT_ID" || -z "$EDGE_URL" ]]; then
  echo "Usage: $0 <GCP_PROJECT_ID> <EDGE_URL> [CLOUDFLARE_TUNNEL_TOKEN]" >&2
  exit 1
fi

for cmd in gcloud openssl; do
  command -v "$cmd" >/dev/null 2>&1 || {
    echo "Missing required tool: $cmd" >&2
    exit 1
  }
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "==> 1/4 Ensuring locked-down private VPC + Cloud NAT (EIM) via gcp-cloud-setup.sh"
GCP_REGION="$REGION" GCP_ZONE="$ZONE" GCP_SUBNETWORK="$SUBNET" \
  "${SCRIPT_DIR}/gcp-cloud-setup.sh" "$PROJECT_ID" >/dev/null
gcloud services enable iap.googleapis.com --project="$PROJECT_ID" >/dev/null 2>&1 || true

# Allow Google IAP SSH (35.235.240.0/20) ONLY to microVM host instances for
# operator setup/baking (never to session VMs). Priority 900 overrides deny-inbound (1000).
VPC="${GCP_VPC:-cielon-cloud-vpc}"
if ! gcloud compute firewall-rules describe "cielon-allow-iap-microvm-host" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud compute firewall-rules create "cielon-allow-iap-microvm-host" \
    --project="$PROJECT_ID" \
    --network="$VPC" \
    --direction=INGRESS \
    --priority=900 \
    --action=ALLOW \
    --rules=tcp:22 \
    --source-ranges=35.235.240.0/20 \
    --target-tags=cielon-microvm-host >/dev/null
fi

# Bare-metal families (e.g. c3-*-metal) expose native /dev/kvm without enable-vmx.
IS_METAL=0
if [[ "$HOST_MACHINE" == *-metal ]]; then
  IS_METAL=1
fi

IMAGE_ARGS=()
if [[ "$IS_METAL" -eq 1 ]]; then
  IMAGE_ARGS=(--image-family=ubuntu-2404-lts-amd64 --image-project=ubuntu-os-cloud)
else
  echo "==> 2/4 Ensuring nested-virtualization-enabled Ubuntu 24.04 image (${KVM_IMAGE})"
  if ! gcloud compute images describe "$KVM_IMAGE" --project="$PROJECT_ID" >/dev/null 2>&1; then
    gcloud compute images create "$KVM_IMAGE" \
      --project="$PROJECT_ID" \
      --source-image-family=ubuntu-2404-lts-amd64 \
      --source-image-project=ubuntu-os-cloud \
      --licenses="https://www.googleapis.com/compute/v1/projects/vm-options/global/licenses/enable-vmx"
  fi
  IMAGE_ARGS=(--image="$KVM_IMAGE")
fi

STARTUP_FILE="$(mktemp)"
trap 'rm -f "$STARTUP_FILE"' EXIT

cat >"$STARTUP_FILE" <<EOF
#!/usr/bin/env bash
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive

apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  curl ca-certificates gnupg lvm2 nftables iproute2 e2fsprogs debootstrap zstd jq file >/dev/null

# 1. Install pinned Firecracker + jailer binaries
if ! /usr/local/bin/firecracker --version 2>/dev/null | grep -q "${FC_VERSION#v}"; then
  FC_TMP="\$(mktemp -d)"
  curl -fsSL "https://github.com/firecracker-microvm/firecracker/releases/download/${FC_VERSION}/firecracker-${FC_VERSION}-x86_64.tgz" \
    -o "\${FC_TMP}/fc.tgz"
  tar -xzf "\${FC_TMP}/fc.tgz" -C "\$FC_TMP"
  install -m 0755 "\${FC_TMP}/release-${FC_VERSION}-x86_64/firecracker-${FC_VERSION}-x86_64" /usr/local/bin/firecracker
  install -m 0755 "\${FC_TMP}/release-${FC_VERSION}-x86_64/jailer-${FC_VERSION}-x86_64" /usr/local/bin/jailer
  rm -rf "\$FC_TMP"
fi

# 2. Configure Local SSD NVMe drives into LVM thin pool (cielon-vg/thinpool) + data mount
NVME_DEVS=()
for dev in /dev/disk/by-id/google-local-nvme-ssd-*; do
  [ -e "\$dev" ] && NVME_DEVS+=("\$(readlink -f "\$dev")")
done

mkdir -p /var/lib/cielon-microvm/images /var/lib/cielon-microvm/snapshots /var/lib/cielon-microvm/run
if [ "\${#NVME_DEVS[@]}" -gt 0 ] && ! vgs cielon-vg >/dev/null 2>&1; then
  for d in "\${NVME_DEVS[@]}"; do
    pvcreate -ff -y "\$d" >/dev/null
  done
  vgcreate cielon-vg "\${NVME_DEVS[@]}" >/dev/null
  # Reserve 25% of NVMe for RAM snapshots + SQLite DB (/var/lib/cielon-microvm)
  # and 70% for the LVM thin pool (microVM rootfs CoW clones).
  lvcreate -l 25%FREE -n data cielon-vg >/dev/null
  mkfs.ext4 -q -F /dev/cielon-vg/data
  mount /dev/cielon-vg/data /var/lib/cielon-microvm
  grep -q '/dev/cielon-vg/data' /etc/fstab || echo '/dev/cielon-vg/data /var/lib/cielon-microvm ext4 defaults,noatime,nofail 0 2' >>/etc/fstab
  lvcreate -l 90%FREE --thinpool thinpool cielon-vg >/dev/null
  mkdir -p /var/lib/cielon-microvm/images /var/lib/cielon-microvm/snapshots /var/lib/cielon-microvm/run
fi

# 3. Install cloudflared for outbound-only Cloudflare Tunnel (zero public ingress)
if ! command -v cloudflared >/dev/null 2>&1; then
  curl -fsSL https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64 \
    -o /usr/local/bin/cloudflared
  chmod 0755 /usr/local/bin/cloudflared
fi

HOST_CPUS="\$(nproc)"
HOST_MEM_MIB="\$(awk '/MemTotal/ {printf "%d", int(\$2 / 1024 * 0.85)}' /proc/meminfo)"
MAX_VCPUS="\$((HOST_CPUS * 4))"
UPLINK="\$(ip route show default | awk '/default/ {print \$5; exit}')"
HOST_PRIV_IP="\$(ip -4 addr show dev "\${UPLINK:-ens4}" | awk '/inet / {sub(/\/.*/, "", \$2); print \$2; exit}')"
BIND_ADDR="\${HOST_PRIV_IP:-127.0.0.1}:8788"

# 4. Write host daemon environment (0600)
install -d -m 0700 /etc/cielon-microvm
cat >/etc/cielon-microvm/env <<ENVFILE
CIELON_MICROVM_HOST_ID=${HOST_NAME}
CIELON_MICROVM_BIND=\${BIND_ADDR}
GCP_MICROVM_AUTH_SECRET=${AUTH_SECRET}
CIELON_MICROVM_DATA_DIR=/var/lib/cielon-microvm
CIELON_MICROVM_STORAGE=lvm-thin
CIELON_MICROVM_LVM_VG=cielon-vg
CIELON_MICROVM_LVM_POOL=thinpool
CIELON_MICROVM_LVM_BASE_LV=rootfs-base
CIELON_MICROVM_BACKEND=firecracker
CIELON_MICROVM_MAX_VMS=24
CIELON_MICROVM_MAX_VCPUS=\${MAX_VCPUS}
CIELON_MICROVM_MAX_MEMORY_MIB=\${HOST_MEM_MIB}
CIELON_MICROVM_UPLINK=\${UPLINK:-ens4}
RUST_LOG=info
ENVFILE
chmod 0600 /etc/cielon-microvm/env

# 5. Install cielon-microvm-host systemd service
cat >/etc/systemd/system/cielon-microvm-host.service <<'UNIT'
[Unit]
Description=Cielon Firecracker MicroVM Host Daemon
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile=/etc/cielon-microvm/env
ExecStart=/usr/local/bin/cielon-microvm-host serve
Restart=always
RestartSec=2
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
UNIT

if [ -n "${TUNNEL_TOKEN}" ]; then
  printf 'CLOUDFLARE_TUNNEL_TOKEN=%s\n' "${TUNNEL_TOKEN}" >/etc/cielon-microvm/tunnel.env
  chmod 0600 /etc/cielon-microvm/tunnel.env
  cat >/etc/systemd/system/cielon-cloudflared.service <<'UNIT'
[Unit]
Description=Cloudflare Tunnel for Cielon MicroVM Host
After=network-online.target cielon-microvm-host.service
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile=/etc/cielon-microvm/tunnel.env
ExecStart=/usr/local/bin/cloudflared tunnel --no-autoupdate run --token \$CLOUDFLARE_TUNNEL_TOKEN
Restart=always
RestartSec=2

[Install]
WantedBy=multi-user.target
UNIT
fi

systemctl daemon-reload
systemctl enable cielon-microvm-host.service >/dev/null
if [ -x /usr/local/bin/cielon-microvm-host ]; then
  systemctl restart cielon-microvm-host.service || true
fi
if [ -f /etc/systemd/system/cielon-cloudflared.service ]; then
  systemctl enable --now cielon-cloudflared.service >/dev/null || true
fi
EOF

LOCAL_SSD_ARGS=()
for _ in $(seq 1 "$LOCAL_SSDS"); do
  LOCAL_SSD_ARGS+=(--local-ssd=interface=NVME)
done

echo "==> 3/4 Ensuring KVM host VM (${HOST_NAME} · ${HOST_MACHINE} · ${LOCAL_SSDS}x375GB NVMe)"
if ! gcloud compute instances describe "$HOST_NAME" --zone="$ZONE" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud compute instances create "$HOST_NAME" \
    --project="$PROJECT_ID" \
    --zone="$ZONE" \
    --machine-type="$HOST_MACHINE" \
    --subnet="$SUBNET" \
    --no-address \
    --no-service-account \
    --no-scopes \
    --tags=cielon-microvm-host \
    "${IMAGE_ARGS[@]}" \
    --boot-disk-size=50GB \
    --boot-disk-type=pd-ssd \
    "${LOCAL_SSD_ARGS[@]}" \
    --metadata="enable-oslogin=TRUE" \
    --metadata-from-file="startup-script=${STARTUP_FILE}"
else
  echo "    Host VM ${HOST_NAME} already exists in ${ZONE}; skipping create."
fi

echo "==> 4/4 Done! Next steps to finish activating SANDBOX_PROVIDER=\"gcp-microvm\":"
echo ""
echo "  1. Build & copy the Linux cielon-microvm-host binary to the host via IAP:"
echo "       cargo build --release -p cielon-microvm-host --target x86_64-unknown-linux-gnu"
echo "       gcloud compute scp target/x86_64-unknown-linux-gnu/release/cielon-microvm-host ${HOST_NAME}:/tmp/ --tunnel-through-iap --zone=${ZONE} --project=${PROJECT_ID}"
echo "       gcloud compute ssh ${HOST_NAME} --tunnel-through-iap --zone=${ZONE} --project=${PROJECT_ID} -- 'sudo install -m 0755 /tmp/cielon-microvm-host /usr/local/bin/cielon-microvm-host && rm -f /tmp/cielon-microvm-host'"
echo ""
echo "  2. Bake the Firecracker kernel (vmlinux) + Ubuntu 24.04 ext4 rootfs on the host:"
echo "       gcloud compute scp scripts/gcp-microvm-bake.sh ${HOST_NAME}:/tmp/ --tunnel-through-iap --zone=${ZONE} --project=${PROJECT_ID}"
echo "       gcloud compute ssh ${HOST_NAME} --tunnel-through-iap --zone=${ZONE} --project=${PROJECT_ID} -- 'sudo /tmp/gcp-microvm-bake.sh \"${EDGE_URL}\" && sudo /usr/local/bin/cielon-microvm-host check && sudo systemctl restart cielon-microvm-host'"
echo ""
echo "  3. Connect via Cloudflare Workers VPC Service (private, zero public DNS) or Tunnel hostname,"
echo "     upload the HMAC secret to Cloudflare Workers, and enable the provider:"
echo "       npx wrangler secret put GCP_MICROVM_AUTH_SECRET -c edge/wrangler.selfhost.jsonc"
echo ""
echo "     In edge/wrangler.selfhost.jsonc:"
echo "       \"SANDBOX_PROVIDER\": \"gcp-microvm\","
echo "       \"GCP_ZONE\": \"${ZONE}\""
echo "     Plus either a vpc_services binding (GCP_MICROVM_VPC) or GCP_MICROVM_HOST_URL."
