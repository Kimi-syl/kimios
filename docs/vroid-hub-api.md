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
3. ~~A redirect target for `kimios://oauth`~~ — done, see "How sign-in works"
   below. No intent filter is involved: the redirect is caught inside the
   in-app WebView.
4. ~~ClientID + ClientSecret from a registered application~~ — done, see above
5. ~~Token storage~~ — done, `/disk/pet/oauth_token.json`; **refresh is not
   implemented yet** (`TokenStore` keeps `refresh_token` but nothing calls it)
6. The license flow itself — not wired up yet

## How sign-in works

`SYS_OPEN_URL` (45) already opened an in-app `WebActivity`, so the whole
round-trip stays inside one process and needs no manifest changes:

1. `oauthflow::begin()` mints a PKCE verifier and `state`, writes both to
   `/disk/pet/oauth_pending.txt`, and opens the authorize URL with `k::open_url`.
   The exact URL is also written to `/disk/pet/oauth_url.txt` so a failed
   sign-in can be diagnosed from a shell.
2. `WebActivity.CallbackClient.shouldOverrideUrlLoading` intercepts the
   `kimios://oauth?code=…&state=…` redirect, writes it atomically to
   `/disk/oauth_callback.txt` and closes itself. Without this override the
   WebView would just fail on the unknown scheme.
3. The main loop calls `oauthflow::poll()`, which checks `state` against the
   pending value, POSTs the code to `/oauth/token`, and parses the response.
   `access_token` and `refresh_token` are kept in `/disk/pet/oauth_token.json`,
   which `oauthflow::init()` re-reads at startup.

The Avatars tab shows the session state in a bar above the list
(`Hub: signed out` / `waiting for approval` / `signed in` / `sign-in failed`)
with a Sign in / Cancel / Retry / Sign out button.

### Verifying the capture without a login

`kimi_test_oauth_capture()` (JNI `nativeOAuthCapture`, intent extra `oauthcap`)
mints a real verifier/state pair and opens a throwaway page that redirects to
`kimios://oauth?code=bogus_code&state=…`. That exercises capture, the state
check, the token POST and the error path in one pass; VRoid answers
`400 invalid_grant`, which is the correct end state for a bogus code:

```sh
adb shell am start -n com.kimios.libos/.MainActivity --es oauthcap 1
adb shell run-as com.kimios.libos cat files/disk/pet/oauth_token.json
```

Only a genuine code — which needs the user's pixiv password — is left to a
human.

