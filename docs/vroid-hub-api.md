# VRoid Hub API — what is actually reachable

Findings from probing the live service on 2026-11-29, plus the official reference
read in a real browser (`https://developer.vroid.com/en/api/`) on 2026-11-29.
Recorded because the answers are not obvious and cost real time to establish.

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

## OAuth 2.0 — the authoritative flow

Confirmed from the official reference (`/en/api/oauth-api.html`). All three
endpoints want `X-Api-Version: 11`. The scope is the literal string `default`.

### 1. Authorize (browser round-trip)

```
GET https://hub.vroid.com/oauth/authorize
```

| Param | Required | Notes |
|---|---|---|
| `response_type` | yes | `code` |
| `client_id` | yes | Application ID |
| `redirect_uri` | yes | must match the registered URI exactly |
| `scope` | yes | `default` |
| `state` | yes | CSRF token, verify on return |
| `code_challenge` | yes | `BASE64URL(SHA256(code_verifier))`, no padding |
| `code_challenge_method` | yes | **only `S256` is supported** |

Returns `302` to `redirect_uri?code=…&state=…`, or a `400` OAuth error.

**PKCE is mandatory** — there is no plain-`code` mode. So the client needs
SHA-256 and base64url before it can even start the flow.

### 2. Token

```
POST https://hub.vroid.com/oauth/token
```

Body: `client_id`, `client_secret`, `redirect_uri`, `grant_type=authorization_code`,
`code`, `code_verifier`. `code_verifier` is 43–128 chars from
`[A-Za-z0-9-._~]` (RFC 7636).

Response: `{ access_token, token_type, expires_in, refresh_token }`. Refresh with
`grant_type=refresh_token` + `refresh_token`. Send the result as
`Authorization: Bearer <access_token>`.

This is a **POST with a form body** — the current `SYS_FETCH`/`SYS_FETCH_HDR`
path is GET-only, so token exchange needs new plumbing regardless of anything else.

### 3. Revoke

`POST https://hub.vroid.com/oauth/revoke` with `client_id`, `client_secret`,
`token`, and the Bearer header.

### Redirect URI: what actually works

The registration form states this outright:

> For mobile applications, use a Custom URL Scheme like
> `my-vroidsdk-app://vroidhub`.
> Use `urn:ietf:wg:oauth:2.0:oob` if your application can not set the redirect
> URI.

So for KimiOS the redirect is a **custom scheme**, not a loopback listener:

```
kimios://oauth
urn:ietf:wg:oauth:2.0:oob
```

The `oob` value is the fallback for builds that cannot receive a scheme (the
user copies the code back by hand). Both are registered on the application, and
`redirect_uri` in the authorize *and* token requests must match one of them
**exactly**.

Note this contradicts the loopback advice that used to live in this section: a
plain `http://localhost` URI does work for a *desktop* example app, but for
KimiOS a custom scheme is simpler and is what the form recommends. There is no
need to run a loopback HTTP listener inside the OS.

### Registering an application is gated

`https://hub.vroid.com/oauth/applications` is real but requires a pixiv sign-in,
and creation goes through the developer-registration form at
`https://hub.vroid.com/developer/registration` ("please make application from
here"). It is not self-serve anonymous. ClientID + ClientSecret come from the
application's own page afterwards.

Note `https://hub.vroid.com/en/oauth/applications` is a **404** — the path takes
no locale prefix.

### The KimiOS application

Created 2026-11-29: <https://hub.vroid.com/oauth/applications/1972>

| field | value |
| --- | --- |
| scope | `default` |
| redirect URI | `kimios://oauth`, `urn:ietf:wg:oauth:2.0:oob` |
| platforms | Android, iOS |
| supported formats | VRM 0.0, VRM 1.0 |
| browsing restrictions | all ages (editable on the application page) |

ClientID and ClientSecret live in `.oauth-credentials.json` at the repo root,
which is **git-ignored**. Do not commit them, do not paste them into an issue,
and rotate them from the application page if they ever leak.

## Downloading: the license flow

Authoritative, from `/en/api/load-character.html`:

1. `POST /api/download_licenses` with `character_model_id`
   → `{ data: { id, character_model_id, character_model_version_id,
   is_public_visibility, is_private_visibility, expires_at } }`
   Errors: `401 OAUTH_UNAUTHORIZED | OAUTH_AUTHORIZATION_REQUIRED |
   COMMON_SIGNED_IN_REQUIRED`, `403 OAUTH_FORBIDDEN`, `404 COMMON_NOT_FOUND`.
2. `GET /api/download_licenses/{id}/download` → **`302`** to an AWS S3 presigned URL.
3. `DELETE /api/download_licenses/{id}` invalidates the license afterwards.

Without a session, step 1 returns `401 COMMON_SIGNED_IN_REQUIRED` — verified by
probing. Guessing CDN paths (`/vrm/{id}.vrm`, `/character_models/{id}.vrm`)
gives `403`.

So a client secret or API key is **not sufficient**; the user must sign in.

Also note `is_downloadable` is false for most models — roughly **16 of every 100**
in the pages sampled. Creators opt in per model.

## What this means for the Avatars tab

Browsing already works: `SYS_FETCH_HDR` (syscall 61) sends `X-Api-Version`, and
`user/kimi-gui/src/hub.rs` pages through the catalog.

Downloading needs, in order:

1. ~~SHA-256 + base64url in `no_std` for the PKCE challenge~~ — done,
   `user/kimi-gui/src/sha256.rs`
2. ~~POST with a form body on the fetch path~~ — done, `SYS_FETCH_POST` (62)
3. A custom-scheme intent filter for `kimios://oauth`, plus a paste-a-code path
   for the `oob` redirect
4. ~~ClientID + ClientSecret from a registered application~~ — done, see above
5. Token storage, plus refresh

Until then, the shipped catalog is the set of models published as plain
downloadable files — see `assets/catalog/models.json`.
