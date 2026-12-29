# Deploy your own

Vantage runs on a Supabase project (database, auth, Edge Function) and a Cloudflare Worker (the web app).

## Supabase

1. Create a project, then `supabase link --project-ref <ref>`.
2. `pnpm run supabase:deploy` applies the migrations and deploys the functions.
3. Set the functions' secrets: `supabase secrets set VANTAGE_SITE_URL=<site>`, where `<site>` is the web app's URL (see Cloudflare).
4. Auth settings SHOULD match `[auth]` in `supabase/config.toml`: sign-ups off (the function creates accounts), email provider on, minimum password length 8. Vantage sends no email.
5. Optional: run `supabase/seed/00_template.sql` in the SQL editor for the default watchlist new accounts start from. The other seed files MUST NOT run on a hosted project.

## Cloudflare

1. Fill in `.env` from `.env.example`.
2. `pnpm run deploy`. The site is `https://<name>.<subdomain>.workers.dev`, where `<name>` is `name` in `app/wrangler.jsonc`.
3. Optional: add a Custom Domain to the Worker in the Cloudflare dashboard (Settings, Domains & Routes). It is account state, not config, so later deploys keep it.

## CI on Umber

Production uses an [Umber VM](https://github.com/thisismydesign/umber-vm) with Deno.
CI tests on local Supabase. On `main` it deploys the backend through Cloudflare Access,
updates the Worker and checks the public site. The VM MUST set `UMBER_PUBLIC_URL` to
the API origin and `UMBER_SITE_URL` to the site origin.

| Repository variables    | Repository secrets            |
| ----------------------- | ----------------------------- |
| `UMBER_API_URL`         | `UMBER_DEPLOY_KEY`           |
| `UMBER_PUBLISHABLE_KEY` | `TUNNEL_SERVICE_TOKEN_ID`    |
| `UMBER_KNOWN_HOSTS`     | `TUNNEL_SERVICE_TOKEN_SECRET`|
| `PRODUCTION_URL`        | `CLOUDFLARE_API_TOKEN`       |
| `CLOUDFLARE_ACCOUNT_ID` |                               |

`UMBER_KNOWN_HOSTS` MUST contain one SSH hostname and its pinned host key.
Access MUST permit only the deploy service token. The SSH key MUST be restricted to the VM deploy command.
