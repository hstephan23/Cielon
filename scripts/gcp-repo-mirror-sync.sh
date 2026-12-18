#!/usr/bin/env bash
# Sync hot GitHub repositories as regional GCS git bundles so new GCP Cloud
# sandboxes seed checkouts at internal GCP bandwidth (~500+ MB/s) and fetch
# only the small delta from GitHub.
#
# Usage:
#   ./scripts/gcp-repo-mirror-sync.sh <GCS_BUCKET> <owner/repo> [owner/repo2 ...]
#
# Example (run via cron / GitHub Actions / Cloud Run Job every 15-30 min):
#   ./scripts/gcp-repo-mirror-sync.sh gs://cielon-repo-mirrors-us-west1 acme/monorepo
#
# Then pass ZERON_CLOUD_REPO_MIRROR_URL="https://storage.googleapis.com/<bucket>/{owner}/{name}.bundle"
# (or a per-session signed URL) to the Cloud machine.

set -euo pipefail

BUCKET="${1:-}"
shift || true

if [[ -z "$BUCKET" || $# -eq 0 ]]; then
  echo "Usage: $0 gs://<bucket-name> <owner/repo> [...]" >&2
  exit 1
fi

BUCKET="${BUCKET%/}"
CACHE_ROOT="${CIELON_MIRROR_CACHE_DIR:-/tmp/cielon-repo-mirrors}"
DEPTH="${CIELON_MIRROR_DEPTH:-50}"
mkdir -p "$CACHE_ROOT"

for repo in "$@"; do
  owner="${repo%%/*}"
  name="${repo#*/}"
  if [[ "$owner" == "$repo" || -z "$owner" || -z "$name" ]]; then
    echo "skipping invalid repo '$repo' (expected owner/name)" >&2
    continue
  fi
  echo "==> Mirroring ${repo}"
  dir="${CACHE_ROOT}/${owner}__${name}.git"
  bundle="${CACHE_ROOT}/${owner}__${name}.bundle"
  url="https://github.com/${repo}.git"
  if [[ -d "$dir" ]]; then
    git -C "$dir" fetch --prune --depth="$DEPTH" --no-tags origin '+refs/heads/*:refs/heads/*'
  else
    git clone --bare --depth="$DEPTH" --no-tags "$url" "$dir"
  fi
  git -C "$dir" bundle create "$bundle" --branches HEAD
  gsutil -q -h "Cache-Control:private, max-age=300" cp "$bundle" "${BUCKET}/${owner}/${name}.bundle"
  rm -f "$bundle"
  echo "    uploaded ${BUCKET}/${owner}/${name}.bundle"
done
