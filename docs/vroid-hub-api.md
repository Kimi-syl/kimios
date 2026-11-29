# VRoid Hub API — what is actually reachable

Findings from probing the live service on 2026-11-29, plus the archived official
reference (the live docs sit behind Cloudflare and do not render without a
browser). Recorded because the answers are not obvious and cost real time to
establish.

## Summary

| Capability | Auth needed | Works today |
|---|---|---|
| Browse the catalog (`/api/character_models`) | none — one header | **yes** |
| Browse staff picks (`/api/staff_picks`) | none — one header | **yes** |
| Server-side search | — | **no** (params ignored) |
| Download a `.vrm` | **signed-in OAuth session** | no |

## The required header

Every endpoint demands `X-Api-Version`. The current value is **11**.

```sh
curl -H "X-Api-Version: 11" "https://hub.vroid.com/api/character_models?count=20"
```

Without it: `400 COMMON_MISSING_API_VERSION`. It cannot be passed as a query
parameter — `?version=11`, `?api_version=11` and `/api/v11/...` all fail.

`api.vroid.com`, the host named in older documentation, is **NXDOMAIN** (verified
via DNS-over-HTTPS). The API now lives on `hub.vroid.com`.

## What browsing returns

`GET /api/character_models?count=20` returns `{ data: [...], _links: { next } }`.
Entries are **flat** (unlike `/api/staff_picks`, which nests them under
`character_model`). Fields that matter to us:

- `id`, `name`, `is_downloadable`, `heart_count`, `download_count`
- `portrait_image.w300.url` — thumbnail on `vroid-hub.pximg.net`
- `tags[]`, `license{ modification, redistribution, credit, … }`
- `latest_character_model_version` — `triangle_count`, `joint_count`,
  `texture_count`, `material_count`, `vrm_meta`

That version metadata is genuinely useful: it lets a client filter the catalog to
models inside the renderer's arena budget before offering them.

Paging is `_links.next.href`, e.g. `/api/character_models?count=20&max_id=…`.

## Search is client-side only

`word`, `q`, `query`, `keyword` and `search` are **all silently ignored** — every
one returns the same unfiltered page. A search box therefore has to filter
whatever has already been fetched, or fetch-and-filter across pages itself.

## Downloading needs a signed-in user, not an API key

The documented flow is:

1. `POST /api/download_licenses` with `{ character_model_id }` → a license
2. `GET /api/download_licenses/{id}/download` → `302` to a presigned S3 URL

Step 1 returns **`401 COMMON_SIGNED_IN_REQUIRED`** without a user session, and
guessing CDN paths (`/vrm/{id}.vrm`, `/character_models/{id}.vrm`) gives `403`.

So a client secret or API key is **not sufficient**. It needs the full OAuth
authorization-code flow:

1. Register as a developer, then create an application at
   `https://hub.vroid.com/oauth/applications` → ClientID + ClientSecret
2. Authorize the user against the app (browser, redirect URI)
3. Use the resulting token for the license call

Also note `is_downloadable` is false for most models — roughly **16 of every 100**
in the pages sampled. Creators opt in per model.

## What this means for the Avatars tab

Browsing the hub from the device needs one change to the fetch path: the current
syscall sets only `User-Agent` (plus an optional `Authorization: Bearer`), so
`X-Api-Version` cannot be sent. Adding a generic single-header fetch would unlock
catalog browsing.

Downloading is a different order of work and cannot be faked: it requires the
OAuth flow above plus per-model permission. Until then, the shipped catalog is
the set of models published as plain downloadable files — see
`assets/catalog/models.json`.
