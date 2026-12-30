# iOS / Android feature parity

This matrix tracks the shared libOS userland against the two host dispatchers.
"Shared" means the code lives in `user/libkimi` + `user/kimi-gui` and is
compiled into both the APK and the IPA. "Android host" means the feature uses
the Android C/Java dispatcher; "iOS host" means the Swift/ObjC dispatcher
implements it with Apple frameworks and the embedded iSH-ARM64 guest.

> **Both Android and iOS run the full KimiOS userland and Linux command
> environment.** On iOS, the IPA embeds **iSH-ARM64** (`OpenMinis/ish-arm64`),
> a threaded-code ARM64 Linux userspace interpreter with no JIT. Alpine is
> bundled as a fakefs rootfs, `/disk` is bind-mounted into the guest, `/root`
> maps to `/disk/home`, and `KimiGuestTools` installs the exact same 45
> SHA-256-verified Alpine aarch64 packages (`guest-aarch64.list`) on demand.
>
> iSH is **GPLv3**; the distributed IPA is a GPLv3 combined work. See `NOTICE`.

## Implemented on both Android and iOS

| Feature | Shared userland | Android host | iOS host |
|---|---|---|---|
| Dynamic portrait framebuffer, Metal/ANativeWindow display | yes | yes | yes |
| Primary-finger touch, cancel, and two-finger pinch (Maps) | yes | yes | yes |
| Hardware keyboard + Back/Escape handling | yes | yes | yes |
| Filesystem `/disk/` + RamFS CRUD + atomic `rename` | yes | yes | yes |
| TCP/DNS sockets | yes | yes | yes |
| Local time / RTC / uptime / sleep | yes | yes | yes |
| `SYS_SYMLINK` (mirrored into iSH `/disk/alpine/root/...`) | yes | yes | yes |
| Sync HTTP(S) (`42`, `59`, `61`, `62`, `63`: headers, POST, redirects) | yes | yes | yes (`URLSession`) |
| 4-slot async GET/POST + cookie jar + response headers (`57/58/65-68`) | yes | yes | yes (`URLSession`) |
| Location fix | yes | yes | yes (`CoreLocation`) |
| Open URL (WebView / Safari) | yes | yes | yes |
| Audio play/pause/stop/query | yes | yes | yes (`AVAudioPlayer`) |
| File import & Theme Store ZIP import/export picker (`SYS_IMPORT_FILE`) | yes | yes (SAF) | yes (`UIDocumentPicker`) |
| Theme Store (Featured, Library, Lively ZIP import, Export, Lock layouts) | yes | yes | yes |
| System info (`battery_block`), process list, file copy | yes | yes | yes |
| Window/screen brightness slider (`SYS_SET_WINDOW_BRIGHTNESS` 69) | yes | yes | yes (`UIScreen`) |
| Wi-Fi status & Settings shortcut (`SYS_DEVICE_CONNECTIONS` 70) | yes | yes | yes (`NWPathMonitor`) |
| Embedded browser pixel bridge (`SYS_WEB` 48) | yes | Android WebView | `WKWebView` |
| VT/ANSI terminal renderer, colours, cursor, key strip | yes | yes | yes |
| Local OpenCode server & TUI | yes | yes | yes (`NodeMobile` + `iSH`) |
| Command tools on-demand setup (`guest-aarch64.list`, `SYS_PROC` 9) | yes | yes (`GuestTools.java`) | yes (`KimiGuestTools.swift`) |
| Coding agents (`OpenCode`, `Claude`, `Codex`, `Gemini`, `Aider`) + scoped session keys (`SYS_PROC` 8) | yes | yes | yes (`KimiISH` `exec "$@"`) |
| Plugins (`native`, `python`, `node`) (`SYS_PLUGIN_RUN` 54/55) | yes | yes | yes (`KimiISH`) |

## Platform-specific differences

| Feature | Difference |
|---|---|
| `SYS_WIN32_RUN` (64) | Android-only experimental PE shim (`kimi_win32.c`). |
| `SYS_UI_READ` (60) | Android AccessibilityService snapshot (`KimiA11yService`). |
| `KimiRemoteTTY` | Optional iOS fallback when running against an external `tools/kimi-pty-bridge.py` host. |
