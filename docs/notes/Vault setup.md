---
title: Vault setup
date: 2026-11-29
tags:
  - vault
  - meta
status: stable
---

# Vault setup

How this vault is wired, so it keeps working without re-discovery.

> [!info] This vault lives inside the KimiOS repository
> Path: `kimios/docs/notes` (vault name **`notes`**). It has **no repo of its
> own** — it is a plain folder inside the `kimios` git repository, so these notes
> are versioned together with the code and travel in the same pull requests.

## Layout

```
kimios/docs/notes/             ← this vault
  KimiOS.md                    project index (MOC) — start here
  Architecture.md              library-OS design
  Runtime 3D.md                software rasteriser + loader
  Avatars.md                   pet models, catalog, known limits
  Roadmap.md                   done / next / blocked
  Project notes.base           Bases views over every #kimios note
  .obsidian/                   Obsidian config + obsidian-git plugin
```

## How the git plugin monitors the repo

The Git plugin only ever manages the repository that **contains** the vault. Its
`basePath` setting is the bridge for a vault that sits in a subfolder of a bigger
repo — ours:

```json
{ "basePath": "docs/notes", "limitToVault": false }
```

- `basePath` — paths are prefixed with this when talking to git and stripped when
  mapping back, so git operations run at the repo root while Obsidian only sees
  these notes.
- `limitToVault: false` — show every change in the repository, not just this
  folder. That is what makes the plugin useful for the *code* repo, not just notes.

The plugin runs git at the **repo root**, so commits you make here include code
changes too.

> [!important] Automated git policy: pull only
> The plugin is configured to **never commit or push on its own**. It only pulls,
> so the vault and repo stay current with the remote:
>
> | Setting | Value | Meaning |
> |---|---|---|
> | `autoSaveInterval` | `0` | no automatic commit-and-sync |
> | `autoPushInterval` | `0` | no automatic push |
> | `autoBackupAfterFileChange` | `false` | no commit on save |
> | `autoPullInterval` | `60` | pull remote changes hourly |
> | `autoPullOnBoot` | `true` | pull when Obsidian starts |
>
> Committing and pushing stay manual and deliberate: use the plugin's Source
> Control panel, or the terminal. That keeps the plugin from turning half-finished
> work into `vault backup: …` commits on a pull request.

> [!warning] A nested repository would break this
> `docs/notes` must not contain its own `.git` — that would make it a separate
> repository and the plugin would ignore the parent. It was removed when the
> vault moved here.

## Command line

The CLI ships with Obsidian and talks to the **running** app; on Windows use
`Obsidian.com` (the console wrapper), never `Obsidian.exe`, which prints nothing.

```powershell
$ob = "C:\Program Files\Obsidian\Obsidian.com"
& $ob vault=notes search query="multi-skin" limit=5
& $ob vault=notes read file=Avatars
& $ob vault=notes tags sort=count counts
& $ob vault=notes base:query file="Project notes.base" view="All notes" format=md
```

> [!tip] Enabling the CLI is a config flag
> The toggle writes `"cli": true` into `%APPDATA%\obsidian\obsidian.json`. If it
> is ever off, that is where the setting lives — not in the vault.

> [!warning] Two CLI traps
> The first token is always the command, so `--json`/`--copy` must come **after**
> the command name — and `vault=` must be first when both are used.
> `base:views` ignores `file=` and reads the *active* file, so it only works on
> the note currently open in Obsidian.

## Related

- [[KimiOS]] — the project these notes describe
- [[Roadmap]] — what is actually left to do