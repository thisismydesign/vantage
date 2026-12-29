# Technical overview

Purpose: the stack and the principles every change MUST respect. Intent, not implementation.

## Stack

- App: React + Mantine via Vite, static assets on Cloudflare Workers. Addresses are paths (`/portfolio/positions`, `/tools/margin`); the host serves the app for any path that is not a file.
- Backend: [Umber](https://github.com/thisismydesign/umber), a Supabase-compatible server in Rust — Postgres, Auth (email + password, no emails sent), REST. `server/` builds it in as a library and adds [functions](https://github.com/thisismydesign/umber/blob/main/docs/functions-in-rust.md).
- Data: Yahoo Finance (prices, FX), through a client of our own: two endpoints do not need a library. Broker statements (positions, trades) arrive from the owner's agent.

## Principles

### Security first

- Multi-tenant by construction: `owner` column + RLS on every user table. Policies enforce isolation, not application code.
- Secrets never reach the browser. Broker tokens sit in Vault, service role only.
- Every endpoint is rate-limited; public ones more strictly.

### Lean on Umber

- Auth, PostgREST, RLS, Vault and generated OpenAPI before custom code.
- Functions only for what those cannot do.
- They run inside the server, so one that aborts or takes all memory takes everything down.

### One contract between app and backend

- What `app/` and `server/` must agree on is in `shared/`: the responses, the values the schema constrains, the agent-key protocol, the range windows. The server mirrors it in Rust; a change to one side MUST change the other.
- `shared/` holds only that contract. It imports nothing, so it runs in the browser and Node alike.
- Tooling (`supabase/seed/`, `tests/`, `e2e/`) may import any side.

### Mobile-first

### Agent-first

- Everything a person can do, an agent MUST be able to do via the API.
- Capabilities ship with their API and docs.
