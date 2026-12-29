# Deploy your own

Vantage runs on an [Umber VM](https://github.com/thisismydesign/umber-vm) (database, auth, functions) and a Cloudflare Worker (the web app).

## Backend

1. Create the VM without `--deno`. `UMBER_PUBLIC_URL` MUST be the API's origin and `UMBER_SITE_URL` the site's.
2. Put a release together and send it with umber-vm's `host/deploy.sh <project> release`:

   ```bash
   server/umber.sh release
   (cd server && cargo build --release) && cp server/target/release/vantage-server release/server
   cp -r supabase/migrations release/
   ```

3. Umber's defaults fit: sign-ups off (the server creates accounts), minimum password length 8. Vantage sends no email.
4. Optional: run `supabase/seed/00_template.sql` on the database for the default watchlist new accounts start from. The other seed files MUST NOT run in production.

The binary needs a glibc at least as new as that of the machine that built it.

## Cloudflare

1. Fill in `.env` from `.env.example`.
2. `pnpm run deploy`. The site is `https://<name>.<subdomain>.workers.dev`, where `<name>` is `name` in `app/wrangler.jsonc`.
3. Optional: add a Custom Domain to the Worker in the Cloudflare dashboard (Settings, Domains & Routes). It is account state, not config, so later deploys keep it.

## CI

CI builds the server once, tests it with the app, and on `main` deploys that binary through
Cloudflare Access, updates the Worker and checks the public site.

| Repository variables    | Repository secrets            |
| ----------------------- | ----------------------------- |
| `UMBER_API_URL`         | `UMBER_DEPLOY_KEY`            |
| `UMBER_PUBLISHABLE_KEY` | `TUNNEL_SERVICE_TOKEN_ID`     |
| `UMBER_KNOWN_HOSTS`     | `TUNNEL_SERVICE_TOKEN_SECRET` |
| `PRODUCTION_URL`        | `CLOUDFLARE_API_TOKEN`        |
| `CLOUDFLARE_ACCOUNT_ID` |                               |

`UMBER_KNOWN_HOSTS` MUST contain one SSH hostname and its pinned host key.
Access MUST permit only the deploy service token. The SSH key MUST be restricted to the VM deploy command.
