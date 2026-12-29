#!/usr/bin/env bash
# The local backend: PostgreSQL in Docker with the migrations and the template, and the server or the command given.
set -euo pipefail
cd "$(dirname "$0")/.."
set -a
. ./.env.development
ADMIN_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5177/postgres
DATABASE_URL=postgres://authenticator:postgres@127.0.0.1:5177/postgres
UMBER_LISTEN=${SUPABASE_URL#http://}
UMBER_PUBLIC_URL=$SUPABASE_URL
UMBER_SITE_URL=http://localhost:5175
UMBER_JWT_SECRET=only-for-the-local-stack-on-this-machine
UMBER_PUBLISHABLE_KEYS=$VITE_SUPABASE_KEY
UMBER_SECRET_KEYS=$SUPABASE_SECRET_KEY
# Every e2e spec signs in, all from one address.
UMBER_AUTH_RATE_LIMIT=0
set +a

[ server/.bin/umber -nt server/umber.sh ] || server/umber.sh server/.bin
docker start vantage-pg >/dev/null 2>&1 || docker run -d --name vantage-pg -e POSTGRES_PASSWORD=postgres \
  -p 127.0.0.1:5177:5432 postgres:17-alpine -c wal_level=logical >/dev/null
# Over TCP: while the image sets itself up, only the socket answers.
until docker exec vantage-pg pg_isready -qh 127.0.0.1; do sleep 0.5; done
server/.bin/umber migrate supabase/migrations
sql() { docker exec -i vantage-pg psql -U postgres -v ON_ERROR_STOP=1 -qtA "$@"; }
[ "$(sql -c 'select count(*) from public.default_watchlist')" != 0 ] || sql < supabase/seed/00_template.sql
unset ADMIN_DATABASE_URL
[ $# != 0 ] || set -- cargo run --manifest-path server/Cargo.toml
exec "$@"
