#!/usr/bin/env bash
# Bake the Firecracker microVM guest kernel (vmlinux) and trimmed Ubuntu 24.04
# ext4 rootfs image (rootfs.ext4) for Cielon Cloud (`SANDBOX_PROVIDER="gcp-microvm"`).
#
# Run as root on the Linux KVM host (or any Ubuntu 24.04 x86_64 builder host):
#   sudo ./scripts/gcp-microvm-bake.sh <EDGE_URL> [OUTPUT_DIR]
#
# Optional env vars:
#   GCP_BAKE_AGENTS="claude,codex,opencode,pi"
#   ROOTFS_SIZE_GB=12              (initial ext4 build size before shrinking)
#   FIRECRACKER_KERNEL_URL=...     (override x86_64 Firecracker vmlinux URL)
#   FIRECRACKER_KERNEL_PATH=...    (use a local vmlinux file instead of downloading)
#   CIELON_MICROVM_LVM_VG=cielon-vg
#   CIELON_MICROVM_LVM_POOL=thinpool
#   CIELON_MICROVM_LVM_BASE_LV=rootfs-base
#   GCS_OUTPUT_BUCKET=gs://...     (optional: upload vmlinux + rootfs.ext4.zst to GCS)

set -euo pipefail

EDGE_URL="${1:-${ZERON_EDGE_URL:-}}"
OUT_DIR="${2:-/var/lib/cielon-microvm/images}"
BAKE_AGENTS="${GCP_BAKE_AGENTS:-claude,codex,opencode,pi}"
ROOTFS_SIZE_GB="${ROOTFS_SIZE_GB:-12}"
KERNEL_URL="${FIRECRACKER_KERNEL_URL:-https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.10/x86_64/vmlinux-6.1.102}"
KERNEL_PATH="${FIRECRACKER_KERNEL_PATH:-}"
LVM_VG="${CIELON_MICROVM_LVM_VG:-cielon-vg}"
LVM_POOL="${CIELON_MICROVM_LVM_POOL:-thinpool}"
LVM_BASE_LV="${CIELON_MICROVM_LVM_BASE_LV:-rootfs-base}"
GCS_BUCKET="${GCS_OUTPUT_BUCKET:-}"

if [[ -z "$EDGE_URL" ]]; then
  echo "Usage: sudo $0 <EDGE_URL> [OUTPUT_DIR]" >&2
  exit 1
fi

if [[ "$(id -u)" -ne 0 ]]; then
  echo "This script must run as root (for debootstrap, chroot, and ext4 loop mount)." >&2
  exit 1
fi

for cmd in debootstrap mkfs.ext4 e2fsck resize2fs curl tar; do
  command -v "$cmd" >/dev/null 2>&1 || {
    echo "Missing required tool: $cmd (install debootstrap e2fsprogs curl)" >&2
    exit 1
  }
done

mkdir -p "$OUT_DIR"
WORK_DIR="$(mktemp -d /tmp/cielon-microvm-bake.XXXXXX)"
MNT_DIR="${WORK_DIR}/mnt"
IMG_TMP="${WORK_DIR}/rootfs.ext4"
mkdir -p "$MNT_DIR"

cleanup() {
  set +e
  for sub in dev/pts dev proc sys run; do
    mountpoint -q "${MNT_DIR}/${sub}" && umount -lf "${MNT_DIR}/${sub}"
  done
  mountpoint -q "$MNT_DIR" && umount -lf "$MNT_DIR"
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

echo "==> 1/5 Preparing Firecracker guest kernel (vmlinux)"
if [[ -n "$KERNEL_PATH" ]]; then
  cp -f "$KERNEL_PATH" "${OUT_DIR}/vmlinux.tmp"
else
  curl -fsSL "$KERNEL_URL" -o "${OUT_DIR}/vmlinux.tmp"
fi
file "${OUT_DIR}/vmlinux.tmp" 2>/dev/null | grep -qi "ELF" || {
  echo "Downloaded kernel does not look like an ELF vmlinux binary" >&2
  exit 1
}
mv -f "${OUT_DIR}/vmlinux.tmp" "${OUT_DIR}/vmlinux"
chmod 0644 "${OUT_DIR}/vmlinux"

echo "==> 2/5 Creating ${ROOTFS_SIZE_GB}G ext4 rootfs and running debootstrap (Ubuntu 24.04 noble)"
truncate -s "${ROOTFS_SIZE_GB}G" "$IMG_TMP"
mkfs.ext4 -q -F -L cielon-rootfs "$IMG_TMP"
mount -o loop "$IMG_TMP" "$MNT_DIR"

debootstrap --variant=minbase --include=systemd,systemd-sysv,udev,dbus,iproute2,iputils-ping,ca-certificates,curl,sudo,locales \
  noble "$MNT_DIR" http://archive.ubuntu.com/ubuntu

for sub in dev dev/pts proc sys run; do
  mkdir -p "${MNT_DIR}/${sub}"
done
mount --bind /dev "${MNT_DIR}/dev"
mount --bind /dev/pts "${MNT_DIR}/dev/pts"
mount -t proc proc "${MNT_DIR}/proc"
mount -t sysfs sysfs "${MNT_DIR}/sys"

cat >"${MNT_DIR}/etc/apt/sources.list" <<'APT'
deb http://archive.ubuntu.com/ubuntu noble main universe
deb http://archive.ubuntu.com/ubuntu noble-updates main universe
deb http://security.ubuntu.com/ubuntu noble-security main universe
APT

cat >"${MNT_DIR}/etc/resolv.conf" <<'DNS'
nameserver 1.1.1.1
nameserver 8.8.8.8
DNS

cat >"${MNT_DIR}/etc/fstab" <<'FSTAB'
/dev/vda / ext4 defaults,noatime 0 1
FSTAB

echo "cielon-microvm" >"${MNT_DIR}/etc/hostname"
cat >"${MNT_DIR}/etc/hosts" <<'HOSTS'
127.0.0.1 localhost cielon-microvm
::1 localhost ip6-localhost ip6-loopback
HOSTS

echo "==> 3/5 Installing dev toolchain, lean cielon-engine, and pre-baked CLIs inside rootfs"
cat >"${MNT_DIR}/tmp/bake-chroot.sh" <<CHROOT
#!/usr/bin/env bash
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
export LC_ALL=C.UTF-8

apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  git tar unzip jq ripgrep build-essential pkg-config \
  libssl-dev libasound2t64 python3 python3-pip gnupg >/dev/null

# Install GitHub CLI (gh) and Node.js 22 LTS
curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg | dd of=/usr/share/keyrings/githubcli-archive-keyring.gpg >/dev/null 2>&1
chmod go+r /usr/share/keyrings/githubcli-archive-keyring.gpg
echo "deb [arch=\$(dpkg --print-architecture) signed-by=/usr/share/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" >/etc/apt/sources.list.d/github-cli.list
curl -fsSL https://deb.nodesource.com/setup_22.x | bash - >/dev/null
apt-get install -y -qq --no-install-recommends gh nodejs >/dev/null

# Create non-root sandbox user
if ! id -u user >/dev/null 2>&1; then useradd -m -s /bin/bash user; fi
mkdir -p /etc/sudoers.d
printf 'user ALL=(ALL) NOPASSWD:ALL\n' >/etc/sudoers.d/cielon-user
chmod 0440 /etc/sudoers.d/cielon-user

# Install lean headless Cielon engine (no desktop GUI/assets, no identity)
VER="\$(curl -fsSL "${EDGE_URL%/}/releases/latest.txt" | tr -d '[:space:]')"
su - user -c "mkdir -p /home/user/.cielon-app/app/\$VER"
if ! curl -fsSL "${EDGE_URL%/}/releases/cielon-engine-\$VER-linux-x86_64.tar.gz" -o /tmp/cielon.tar.gz 2>/dev/null; then
  rm -f /tmp/cielon.tar.gz
  curl -fsSL "${EDGE_URL%/}/releases/cielon-\$VER-linux-x86_64.tar.gz" -o /tmp/cielon.tar.gz
fi
tar -xzf /tmp/cielon.tar.gz -C "/home/user/.cielon-app/app/\$VER" --strip-components=1
rm -f /tmp/cielon.tar.gz
if [ -x "/home/user/.cielon-app/app/\$VER/cielon-engine" ] && [ ! -L "/home/user/.cielon-app/app/\$VER/cielon" ]; then
  rm -rf "/home/user/.cielon-app/app/\$VER/ui" \
    "/home/user/.cielon-app/app/\$VER/plugins-builtin" \
    "/home/user/.cielon-app/app/\$VER/licenses/fonts" \
    "/home/user/.cielon-app/app/\$VER/cielon.desktop" \
    "/home/user/.cielon-app/app/\$VER/cielon.png" \
    "/home/user/.cielon-app/app/\$VER/zgx-package" \
    "/home/user/.cielon-app/app/\$VER/package-manifest.json" \
    "/home/user/.cielon-app/app/\$VER/install.sh"
  ln -sfn cielon-engine "/home/user/.cielon-app/app/\$VER/cielon"
fi
chown -R user:user /home/user/.cielon-app
su - user -c "/home/user/.cielon-app/app/\$VER/cielon --version >/dev/null"
su - user -c "ln -sfn /home/user/.cielon-app/app/\$VER /home/user/.cielon-app/app/current"

# Pre-bake common agent CLIs (best-effort so flaky upstream mirrors never abort a bake)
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

# Cielon engine systemd units
cat >/etc/systemd/system/cielon-cloud.service <<'UNIT'
[Unit]
Description=Cielon Cloud engine (Firecracker microVM)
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
Description=Start the Cielon Cloud engine on microVM boot
After=cielon-microvm-bootstrap.service

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/bin/systemctl start --no-block cielon-cloud.service

[Install]
WantedBy=multi-user.target
UNIT

# Early Firecracker MMDS v2 bootstrap unit: fetches base64 EnvironmentFile from
# http://169.254.169.254/latest/meta-data/cielon-session-env right after kernel boot.
cat >/usr/local/bin/cielon-microvm-bootstrap <<'BOOT'
#!/bin/sh
set -eu
DATA=/home/user/.cielon-app
MARKER="\$DATA/.microvm-bootstrapped"

if [ -f "\$MARKER" ]; then
  systemctl start --no-block cielon-cloud.service || true
  exit 0
fi

# Ensure static kernel-configured eth0 has an explicit link-local route to Firecracker MMDS.
ip link set dev eth0 up >/dev/null 2>&1 || true
ip route replace 169.254.169.254/32 dev eth0 >/dev/null 2>&1 || true

TOKEN=""
PAYLOAD=""
i=0
while [ "\$i" -lt 40 ]; do
  TOKEN="\$(curl -fsS --connect-timeout 1 --max-time 2 -X PUT \
    -H "X-metadata-token-ttl-seconds: 60" \
    "http://169.254.169.254/latest/api/token" 2>/dev/null || true)"
  if [ -n "\$TOKEN" ]; then
    PAYLOAD="\$(curl -fsS --connect-timeout 1 --max-time 2 \
      -H "X-metadata-token: \$TOKEN" \
      "http://169.254.169.254/latest/meta-data/cielon-session-env" 2>/dev/null || true)"
    if [ -n "\$PAYLOAD" ]; then
      break
    fi
  fi
  i=\$((i + 1))
  sleep 0.1
done

if [ -z "\$PAYLOAD" ]; then
  echo "cielon-microvm-bootstrap: no MMDS cielon-session-env payload found" >&2
  exit 1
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
chmod 0755 /usr/local/bin/cielon-microvm-bootstrap

cat >/etc/systemd/system/cielon-microvm-bootstrap.service <<'UNIT'
[Unit]
Description=Cielon Firecracker MMDS early bootstrap
After=local-fs.target
Before=multi-user.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/bin/cielon-microvm-bootstrap

[Install]
WantedBy=multi-user.target
UNIT

# Enable our units and mask slow non-essential services for <1s cold microVM boot.
mkdir -p /etc/systemd/system/multi-user.target.wants
ln -sf /etc/systemd/system/cielon-microvm-bootstrap.service /etc/systemd/system/multi-user.target.wants/cielon-microvm-bootstrap.service
ln -sf /etc/systemd/system/cielon-cloud-boot.service /etc/systemd/system/multi-user.target.wants/cielon-cloud-boot.service
for svc in \
  systemd-networkd-wait-online.service \
  apt-daily.service apt-daily.timer \
  apt-daily-upgrade.service apt-daily-upgrade.timer \
  e2scrub_all.timer e2scrub_reap.service; do
  ln -sf /dev/null "/etc/systemd/system/\$svc" 2>/dev/null || true
done

apt-get clean
rm -rf /var/lib/apt/lists/* /tmp/* /var/tmp/*
CHROOT

chmod 0755 "${MNT_DIR}/tmp/bake-chroot.sh"
chroot "$MNT_DIR" /tmp/bake-chroot.sh
rm -f "${MNT_DIR}/tmp/bake-chroot.sh"

echo "==> 4/5 Finalizing and compacting ext4 rootfs image"
sync
for sub in dev/pts dev proc sys; do
  umount -lf "${MNT_DIR}/${sub}"
done
umount "$MNT_DIR"

e2fsck -f -y "$IMG_TMP" >/dev/null 2>&1 || true
resize2fs -M "$IMG_TMP" >/dev/null
mv -f "$IMG_TMP" "${OUT_DIR}/rootfs.ext4"
chmod 0644 "${OUT_DIR}/rootfs.ext4"

# If LVM thin pool exists on this host, refresh the read-only base thin LV for O(1) clones.
if command -v lvs >/dev/null 2>&1 && lvs "${LVM_VG}/${LVM_POOL}" >/dev/null 2>&1; then
  echo "==> 5/5 Importing rootfs.ext4 into LVM thin base volume (${LVM_VG}/${LVM_BASE_LV})"
  BASE_LV="/dev/${LVM_VG}/${LVM_BASE_LV}"
  if lvs "${LVM_VG}/${LVM_BASE_LV}" >/dev/null 2>&1; then
    lvremove -f "${LVM_VG}/${LVM_BASE_LV}" >/dev/null
  fi
  lvcreate -V 52G -T "${LVM_VG}/${LVM_POOL}" -n "${LVM_BASE_LV}" >/dev/null
  dd if="${OUT_DIR}/rootfs.ext4" of="$BASE_LV" bs=4M conv=sparse status=none
  e2fsck -f -y "$BASE_LV" >/dev/null 2>&1 || true
  resize2fs "$BASE_LV" >/dev/null 2>&1 || true
  lvchange -p r -ay "${LVM_VG}/${LVM_BASE_LV}" >/dev/null
else
  echo "==> 5/5 Skipping LVM thin import (${LVM_VG}/${LVM_POOL} not present on this host)"
fi

if [[ -n "$GCS_BUCKET" ]] && command -v gsutil >/dev/null 2>&1; then
  BUCKET="${GCS_BUCKET%/}"
  echo "==> Uploading artifacts to ${BUCKET}/microvm/"
  zstd -q -T0 -3 -f "${OUT_DIR}/rootfs.ext4" -o "${WORK_DIR}/rootfs.ext4.zst"
  gsutil -q cp "${OUT_DIR}/vmlinux" "${BUCKET}/microvm/vmlinux"
  gsutil -q cp "${WORK_DIR}/rootfs.ext4.zst" "${BUCKET}/microvm/rootfs.ext4.zst"
fi

echo ""
echo "Done! MicroVM guest artifacts ready in ${OUT_DIR}:"
ls -lh "${OUT_DIR}/vmlinux" "${OUT_DIR}/rootfs.ext4"
