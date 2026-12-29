# Vantage

Portfolio manager.

## Docs

- `README.md` — for humans.
- `docs/` — documentation.
- `AGENTS.md` — how to work here.

## Layout

```
app/                     web app; app/wrangler.jsonc deploys app/dist and worker.ts, which serves /llms.txt
shared/                  the app–backend contract; see docs/technical.md
server/                  Umber with the functions in Rust: vantage (public API, onboarding), watchlist (signed-in prices, lookup)
supabase/migrations/     schema, policies, grants
supabase/seed/           local data: the template, and the dev account (from app/src/lib/demo)
lint/                    custom ESLint rules; each file is on as an error
tests/                   node:test unit specs
```

## Commands

```bash
mise install && pnpm install                
pnpm run backend                               # local stack (needs Docker): the database, and the server built from source
node supabase/seed/dev-account.ts              # once, beside it: the dev account
pnpm run dev                                   # Sign in with empty fields signs in as dev@vantage.test
docker rm -fv vantage-pg                       # the next `backend` starts from an empty database
pnpm run lint && pnpm run typecheck && pnpm run test
(cd server && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
pnpm run e2e                                   # preview build + browser specs on the local stack
E2E_BASE_URL=https://... pnpm run e2e          # same specs against a deployed site; needs .env
```

## Rules

- MUST NOT read `.env`; document new vars in `.env.example`.
- Development and tests MUST use the local stack; only deploys and `E2E_BASE_URL` runs touch production.
- Tables MUST grant their privileges explicitly; the database grants none by default.
- MUST NOT deploy without instruction.
- Schema changes MUST be new migration files.
- User-data tables MUST have `owner` and RLS policies.
- Code MUST explain itself; comments SHOULD NOT be needed. Comments and docs MAY record a reason the code cannot show and MUST NOT explain how it works.
- All prose — comments, docs, messages — MUST stay terse; prescriptions use RFC 2119.
