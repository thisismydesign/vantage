#!/usr/bin/env bash
set -euo pipefail
umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
release="$work/release"
mkdir "$release"

curl -fsSL --retry 3 https://github.com/thisismydesign/umber/releases/download/v0.2.0/umber-x86_64-linux.tar.gz -o "$work/umber.tar.gz"
echo "56b12dd36b00b4a8733b5d89cd6432c279570a520df2cf84dca2fef780686cb0  $work/umber.tar.gz" | sha256sum -c -
tar -xzf "$work/umber.tar.gz" -C "$release"
git archive HEAD:supabase migrations functions | tar -xf - -C "$release"
mkdir "$release/functions/_shared/contract"
git archive HEAD:shared | tar -xf - -C "$release/functions/_shared/contract"
find "$release/functions" -name '*.ts' -exec sed -i 's|"../../../shared/|"../_shared/contract/|g' {} +
cat > "$release/config.toml" <<TOML
[functions.vantage]
verify_jwt = false
[functions.watchlist]
verify_jwt = true
[edge_runtime.secrets]
VANTAGE_INTERNAL_URL = "http://127.0.0.1:8000"
VANTAGE_PUBLIC_URL = "${VITE_SUPABASE_URL:?}"
VANTAGE_SITE_URL = "${PRODUCTION_URL:?}"
TOML

curl -fsSL --retry 3 https://github.com/cloudflare/cloudflared/releases/download/2026.12.2/cloudflared-linux-amd64 -o "$work/cloudflared"
echo "758796d8fdea3c095a6899865e50a7a80b99d12d63a6e0e881ac14dcb1da51c2  $work/cloudflared" | sha256sum -c -
chmod 700 "$work/cloudflared"
printf '%s\n' "${UMBER_DEPLOY_KEY:?}" > "$work/key"
printf '%s\n' "${UMBER_KNOWN_HOSTS:?}" > "$work/known_hosts"
host=${UMBER_KNOWN_HOSTS%% *}
[[ $host =~ ^[a-z0-9.-]+$ ]]
tar -cf - -C "$release" . | ssh -T -i "$work/key" -o BatchMode=yes -o StrictHostKeyChecking=yes \
  -o "UserKnownHostsFile=$work/known_hosts" -o "ProxyCommand=$work/cloudflared access ssh --hostname %h" "root@$host"
curl -fsS --retry 4 "$VITE_SUPABASE_URL/functions/v1/vantage/agent" | grep -F "$VITE_SUPABASE_URL/functions/v1/vantage/openapi.json"
