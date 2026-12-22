#!/usr/bin/env bash
# Provision a locked-down private GCP VPC + minimal-privilege Service Account
# for Cielon Cloud sandboxes (`SANDBOX_PROVIDER="gcp"`).
#
# Idempotent: safe to re-run. Defaults to us-west1 / us-west1-b.
#
# Usage:
#   ./scripts/gcp-cloud-setup.sh <GCP_PROJECT_ID> [KEY_OUTPUT_PATH]
#
# Example:
#   ./scripts/gcp-cloud-setup.sh my-cielon-proj /tmp/cielon-gcp-sa.json

set -euo pipefail

PROJECT_ID="${1:-${GCP_PROJECT_ID:-}}"
KEY_OUT="${2:-}"
REGION="${GCP_REGION:-us-west1}"
ZONE="${GCP_ZONE:-us-west1-b}"
VPC="${GCP_VPC:-cielon-cloud-vpc}"
SUBNET="${GCP_SUBNETWORK:-cielon-cloud-subnet}"
SUBNET_RANGE="${GCP_SUBNET_RANGE:-10.42.0.0/20}"
ROUTER="${GCP_ROUTER:-cielon-cloud-router}"
NAT="${GCP_NAT:-cielon-cloud-nat}"
SANDBOX_TAG="cielon-sandbox"
ROLE_ID="cielonCloudProvisioner"
SA_NAME="cielon-edge-provisioner"

if [[ -z "$PROJECT_ID" ]]; then
  echo "Usage: $0 <GCP_PROJECT_ID> [KEY_OUTPUT_PATH]" >&2
  exit 1
fi

command -v gcloud >/dev/null 2>&1 || {
  echo "gcloud CLI is required: https://cloud.google.com/sdk/docs/install" >&2
  exit 1
}

SA_EMAIL="${SA_NAME}@${PROJECT_ID}.iam.gserviceaccount.com"

echo "==> Configuring project ${PROJECT_ID} (${REGION} / ${ZONE})"
gcloud services enable compute.googleapis.com iam.googleapis.com --project="$PROJECT_ID"

echo "==> Ensuring private VPC (${VPC}) and subnet (${SUBNET} ${SUBNET_RANGE})"
if ! gcloud compute networks describe "$VPC" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud compute networks create "$VPC" \
    --project="$PROJECT_ID" \
    --subnet-mode=custom
fi

if ! gcloud compute networks subnets describe "$SUBNET" --region="$REGION" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud compute networks subnets create "$SUBNET" \
    --project="$PROJECT_ID" \
    --network="$VPC" \
    --region="$REGION" \
    --range="$SUBNET_RANGE" \
    --no-enable-private-ip-google-access
fi

echo "==> Ensuring Cloud Router + Cloud NAT (outbound-only internet, zero public VM IPs)"
if ! gcloud compute routers describe "$ROUTER" --region="$REGION" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud compute routers create "$ROUTER" \
    --project="$PROJECT_ID" \
    --network="$VPC" \
    --region="$REGION"
fi

if ! gcloud compute routers nats describe "$NAT" --router="$ROUTER" --region="$REGION" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud compute routers nats create "$NAT" \
    --project="$PROJECT_ID" \
    --router="$ROUTER" \
    --region="$REGION" \
    --auto-allocate-nat-external-ips \
    --nat-custom-subnet-ip-ranges="$SUBNET" \
    --enable-endpoint-independent-mapping \
    --min-ports-per-vm=256
else
  # Ensure Endpoint-Independent Mapping is enabled on existing NAT gateways so
  # direct P2P WebRTC terminal links (`cielon-term-link`) can hole-punch without
  # relaying every keystroke through DeviceRoom DO.
  gcloud compute routers nats update "$NAT" \
    --project="$PROJECT_ID" \
    --router="$ROUTER" \
    --region="$REGION" \
    --no-enable-dynamic-port-allocation \
    --enable-endpoint-independent-mapping \
    --min-ports-per-vm=256 >/dev/null
fi

echo "==> Ensuring isolation firewall rules (deny all inbound + deny VM-to-VM lateral traffic)"
if ! gcloud compute firewall-rules describe "cielon-deny-vm-to-vm-egress" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud compute firewall-rules create "cielon-deny-vm-to-vm-egress" \
    --project="$PROJECT_ID" \
    --network="$VPC" \
    --direction=EGRESS \
    --priority=100 \
    --action=DENY \
    --rules=all \
    --target-tags="$SANDBOX_TAG" \
    --destination-ranges="$SUBNET_RANGE"
fi

if ! gcloud compute firewall-rules describe "cielon-deny-inbound" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud compute firewall-rules create "cielon-deny-inbound" \
    --project="$PROJECT_ID" \
    --network="$VPC" \
    --direction=INGRESS \
    --priority=1000 \
    --action=DENY \
    --rules=all \
    --source-ranges=0.0.0.0/0
fi

echo "==> Ensuring minimal-privilege IAM role (${ROLE_ID}) and Service Account (${SA_EMAIL})"
PERMS=(
  compute.disks.create
  compute.images.getFromFamily
  compute.images.useReadOnly
  compute.instances.create
  compute.instances.delete
  compute.instances.get
  compute.instances.list
  compute.instances.reset
  compute.instances.resume
  compute.instances.setLabels
  compute.instances.setMachineType
  compute.instances.setMetadata
  compute.instances.setTags
  compute.instances.start
  compute.instances.stop
  compute.instances.suspend
  compute.subnetworks.use
  compute.zoneOperations.get
)
PERMS_CSV="$(IFS=,; echo "${PERMS[*]}")"

if gcloud iam roles describe "$ROLE_ID" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud iam roles update "$ROLE_ID" \
    --project="$PROJECT_ID" \
    --permissions="$PERMS_CSV" \
    --quiet >/dev/null
else
  gcloud iam roles create "$ROLE_ID" \
    --project="$PROJECT_ID" \
    --title="Cielon Cloud Provisioner" \
    --description="Minimal GCE lifecycle permissions for Cielon Cloud sandboxes" \
    --permissions="$PERMS_CSV" \
    --stage=GA \
    --quiet >/dev/null
fi

if ! gcloud iam service-accounts describe "$SA_EMAIL" --project="$PROJECT_ID" >/dev/null 2>&1; then
  gcloud iam service-accounts create "$SA_NAME" \
    --project="$PROJECT_ID" \
    --display-name="Cielon Edge Provisioner"
fi

gcloud projects add-iam-policy-binding "$PROJECT_ID" \
  --member="serviceAccount:${SA_EMAIL}" \
  --role="projects/${PROJECT_ID}/roles/${ROLE_ID}" \
  --condition=None \
  --quiet >/dev/null

if [[ -n "$KEY_OUT" ]]; then
  umask 077
  gcloud iam service-accounts keys create "$KEY_OUT" \
    --iam-account="$SA_EMAIL" \
    --project="$PROJECT_ID"
  chmod 600 "$KEY_OUT"
  echo ""
  echo "Service account key written to: $KEY_OUT (mode 0600)"
  echo "Upload it to Cloudflare Workers and delete the local key file:"
  echo "  cd edge && npx wrangler secret put GCP_SERVICE_ACCOUNT_KEY -c wrangler.selfhost.jsonc < \"$KEY_OUT\" && rm -f \"$KEY_OUT\""
else
  echo ""
  echo "To mint a key for Cloudflare Workers:"
  echo "  gcloud iam service-accounts keys create /tmp/cielon-gcp-sa.json --iam-account=\"${SA_EMAIL}\" --project=\"${PROJECT_ID}\""
  echo "  cd edge && npx wrangler secret put GCP_SERVICE_ACCOUNT_KEY -c wrangler.selfhost.jsonc < /tmp/cielon-gcp-sa.json && rm -f /tmp/cielon-gcp-sa.json"
fi

echo ""
echo "Done! Update edge/wrangler.selfhost.jsonc vars with:"
echo "  \"GCP_PROJECT_ID\": \"${PROJECT_ID}\","
echo "  \"GCP_ZONE\": \"${ZONE}\","
echo "  \"GCP_SUBNETWORK\": \"${SUBNET}\""
