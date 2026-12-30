#!/bin/bash
# Link and run every host harness in this directory under qemu.
#
#   tools/host/run-all.sh [render-page.html] [render-out.ppm]
#
# Requires: tools/host/build-host-lib.sh to have produced $HOME/libkimi_gui.a,
# aarch64-linux-gnu-gcc with the fedora sysroot, and qemu-aarch64-static.
set -u
export HOME=${HOME:-/home/kimi}

HERE=$(cd "$(dirname "$0")" && pwd)
LIB=$HOME/libkimi_gui.a
SYSROOT=/usr/aarch64-redhat-linux/sys-root/fc44
CC="aarch64-linux-gnu-gcc --sysroot=$SYSROOT -fno-link-libatomic -O2"
STUB=$HERE/rust_eh_stub.c
FS=$HERE/kimi_host_fs.c
PAGE=${1:-$HERE/pages/page_test.html}
OUT=${2:-$HERE/out/page_test.ppm}
ROOT=${3:-$HERE/kimiroot}

[ -f "$LIB" ] || { echo "MISSING $LIB (run build-host-lib.sh)"; exit 2; }
[ -f "$STUB" ] || { echo 'void rust_eh_personality(void) {}' > "$STUB"; }

fail=0
mkdir -p "$HOME/harness-out" "$ROOT" "$(dirname "$OUT")"

# Harnesses that bring their own filesystem bridge (and, for the pure-logic
# checks, their own "unavailable" syscall stubs, so they must not also link
# kimi_host_fs.c).
for name in oauth_checks gunzip_file model_load js recents_thumb notice; do
    src=$HERE/harness_$name.c
    [ -f "$src" ] || continue
    $CC -o "$HOME/harness-out/$name" "$src" "$STUB" "$LIB" -lpthread -lm -static || {
        echo "LINK FAILED: $name"; fail=1; continue; }
    echo "--- $name"
    qemu-aarch64-static "$HOME/harness-out/$name" || fail=1
done

# Harnesses that read /disk through the shared bridge.
for name in ui_scroll; do
    src=$HERE/harness_$name.c
    [ -f "$src" ] || continue
    $CC -o "$HOME/harness-out/$name" "$src" "$FS" "$STUB" "$LIB" -lpthread -lm -static || {
        echo "LINK FAILED: $name"; fail=1; continue; }
    echo "--- $name"
    qemu-aarch64-static "$HOME/harness-out/$name" || fail=1
done

# Files: sorting, icons, wrapping, sizes, paths, back(), the sort chips and the
# folder card count, against a mixed fixture built by the harness itself.
if [ -f "$HERE/harness_files.c" ]; then
    $CC -o "$HOME/harness-out/files" "$HERE/harness_files.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: files"; fail=1; }
    echo "--- files"
    rm -rf "$HOME/files-root"
    qemu-aarch64-static "$HOME/harness-out/files" "$HOME/files-root" || fail=1
fi

# Screen gallery: the real draw path, rendered with no display. Only two
# screens here so the suite stays fast - `render-screens.sh` renders all of
# them for a visual review.
if [ -f "$HERE/harness_screens.c" ]; then
    $CC -o "$HOME/harness-out/screens" "$HERE/harness_screens.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: screens"; fail=1; }
    echo "--- screens"
    qemu-aarch64-static "$HOME/harness-out/screens" "$HOME/screens-root" 21 19 || fail=1
fi

# Shell navigation: real evdev sequences through the real handler. Needs the
# filesystem bridge and a populated disk root (the pet and the saved layout).
if [ -f "$HERE/harness_shell.c" ]; then
    $CC -o "$HOME/harness-out/shell" "$HERE/harness_shell.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: shell"; fail=1; }
    echo "--- shell"
    qemu-aarch64-static "$HOME/harness-out/shell" "$HOME/screens-root" || fail=1
fi

# Image decoder checks (needs the generated fixtures).
if [ -f "$HERE/harness_image.c" ]; then
    $CC -o "$HOME/harness-out/image" "$HERE/harness_image.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: image"; fail=1; }
    echo "--- image"
    qemu-aarch64-static "$HOME/harness-out/image" "$ROOT" \
        img1.png img2.jpg img3.png img4.gif || fail=1
    # A missing file must be rejected (the harness exits non-zero).
    if qemu-aarch64-static "$HOME/harness-out/image" "$ROOT" nope.png >/dev/null 2>&1; then
        echo "FAIL: nope.png was accepted"; fail=1
    else
        echo "nope.png rejected as expected"
    fi
fi

# Page render (the browser engine end to end).
if [ -f "$HERE/harness_page_render.c" ] && [ -f "$PAGE" ]; then
    $CC -o "$HOME/harness-out/render" "$HERE/harness_page_render.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: render"; fail=1; }
    echo "--- render $PAGE"
    qemu-aarch64-static "$HOME/harness-out/render" "$PAGE" "$OUT" "$ROOT" || fail=1
fi

# Cascade checks: the same declaration must resolve the same way whether it
# comes from <style>, style="" or an external stylesheet.
if [ -f "$HERE/harness_decoration.c" ]; then
    $CC -o "$HOME/harness-out/decoration" "$HERE/harness_decoration.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: decoration"; fail=1; }
    echo "--- decoration"
    printf '<html><head><style>a.sty{text-decoration:none}</style></head><body>' > "$HOME/deco.html"
    printf '<p><a class="sty" href="s">style</a> <a style="text-decoration:none" href="i">attr</a>' \
        >> "$HOME/deco.html"
    printf ' <a href="p">plain</a></p></body></html>' >> "$HOME/deco.html"
    qemu-aarch64-static "$HOME/harness-out/decoration" "$HOME/deco.html" "$ROOT" || fail=1
    # The last <a> is plain, so the first one (the <style> case) must be the
    # reported one: underline=0 means the cascade worked.
fi

# In-page anchors: "#section" must scroll the document, not refetch it.
if [ -f "$HERE/harness_anchor.c" ] && [ -f "$HERE/pages/anchor.html" ]; then
    $CC -o "$HOME/harness-out/anchor" "$HERE/harness_anchor.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: anchor"; fail=1; }
    echo "--- anchor"
    qemu-aarch64-static "$HOME/harness-out/anchor" "$HERE/pages/anchor.html" || fail=1
fi

# Form controls: focus, type, submit, and the resulting URL.

if [ -f "$HERE/harness_forms.c" ] && [ -f "$HERE/pages/form_submit.html" ]; then
    $CC -o "$HOME/harness-out/forms" "$HERE/harness_forms.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: forms"; fail=1; }
    echo "--- forms"
    qemu-aarch64-static "$HOME/harness-out/forms" "$HERE/pages/form_submit.html" "$ROOT" || fail=1
fi

# Form serialization (GET/POST query and body) and reload/history intents.
if [ -f "$HERE/harness_form_nav.c" ] && [ -f "$HERE/pages/form_get.html" ]; then
    $CC -o "$HOME/harness-out/form_nav" "$HERE/harness_form_nav.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: form_nav"; fail=1; }
    echo "--- form_nav"
    qemu-aarch64-static "$HOME/harness-out/form_nav" "$HERE" || fail=1
fi

# Out-of-flow boxes: a fixed header must not move when the page scrolls.
if [ -f "$HERE/harness_position.c" ] && [ -f "$HERE/pages/position_long.html" ]; then
    $CC -o "$HOME/harness-out/position" "$HERE/harness_position.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: position"; fail=1; }
    echo "--- position"
    qemu-aarch64-static "$HOME/harness-out/position" "$HERE/pages/position_long.html" "$ROOT" || fail=1
fi

# Address-bar classification: a URL is opened, anything else becomes a search.
if [ -f "$HERE/harness_browser_target.c" ]; then
    $CC -o "$HOME/harness-out/browser_target" "$HERE/harness_browser_target.c" \
        "$FS" "$STUB" "$LIB" -lpthread -lm -static || { echo "LINK FAILED: browser_target"; fail=1; }
    echo "--- browser_target"
    qemu-aarch64-static "$HOME/harness-out/browser_target" || fail=1
fi

# Form controls, driven through the engine: typing, caret, textarea newline,
# the select menu, checkboxes, radios and Tab order.
if [ -f "$HERE/harness_forms_ui.c" ] && [ -f "$HERE/pages/forms_basic.html" ]; then
    $CC -o "$HOME/harness-out/forms_ui" "$HERE/harness_forms_ui.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: forms_ui"; fail=1; }
    echo "--- forms_ui"
    qemu-aarch64-static "$HOME/harness-out/forms_ui" "$HERE/pages/forms_basic.html" || fail=1
fi

# Address bar: a page control that had the keyboard must give it up when the
# reader taps the URL pill, so typing edits the address instead of the field.
if [ -f "$HERE/harness_browser_addr.c" ] && [ -f "$HERE/pages/forms_basic.html" ]; then
    $CC -o "$HOME/harness-out/browser_addr" "$HERE/harness_browser_addr.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: browser_addr"; fail=1; }
    echo "--- browser_addr"
    qemu-aarch64-static "$HOME/harness-out/browser_addr" "$HERE/pages/forms_basic.html" || fail=1
fi

# Fixed, sticky and clipped boxes: position:fixed leaves the flow, sticky
# changes its offset with the scroll inside its containing block, and
# overflow:auto/hidden scissor their children at the border box.
if [ -f "$HERE/harness_fixed_sticky.c" ] && [ -f "$HERE/pages/fixed_sticky.html" ]; then
    $CC -o "$HOME/harness-out/fixed_sticky" "$HERE/harness_fixed_sticky.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: fixed_sticky"; fail=1; }
    echo "--- fixed_sticky"
    qemu-aarch64-static "$HOME/harness-out/fixed_sticky" "$HERE/pages/fixed_sticky.html" || fail=1
fi

# Virtual layout viewport: no meta lays out at 980 CSS px scaled to the
# screen, width=device-width stays 1:1, an explicit width scales, and
# initial-scale pins the zoom.
if [ -f "$HERE/harness_viewport.c" ]; then
    $CC -o "$HOME/harness-out/viewport" "$HERE/harness_viewport.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: viewport"; fail=1; }
    echo "--- viewport"
    qemu-aarch64-static "$HOME/harness-out/viewport" \
        "$HERE/pages/viewport_none.html" "$HERE/pages/viewport_device.html" \
        "$HERE/pages/viewport_fixed.html" || fail=1
fi

# Font family classification: the sheet's `font-family` collapses to the one
# of the three bitmap atlases (serif, sans, monospace) and inherits.
if [ -f "$HERE/harness_fontkind.c" ]; then
    $CC -o "$HOME/harness-out/fontkind" "$HERE/harness_fontkind.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: fontkind"; fail=1; }
    echo "--- fontkind"
    qemu-aarch64-static "$HOME/harness-out/fontkind" "$ROOT" || fail=1
fi

# 2D affine transforms: the fixed-point matrix the browser and the shell share.
if [ -f "$HERE/harness_xform.c" ]; then
    $CC -o "$HOME/harness-out/xform" "$HERE/harness_xform.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: xform"; fail=1; }
    echo "--- xform"
    qemu-aarch64-static "$HOME/harness-out/xform" || fail=1
fi

# UI atlas ladder: the 24 px title face plus the 48 px display face, and the
# picker must resolve 48 px digits to the display face instead of upscaling.
if [ -f "$HERE/harness_ui48.c" ]; then
    $CC -o "$HOME/harness-out/ui48" "$HERE/harness_ui48.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: ui48"; fail=1; }
    echo "--- ui48"
    qemu-aarch64-static "$HOME/harness-out/ui48" || fail=1
fi

# Static 2D transforms: `transform` parsing and the paint matrix. Runs colour
# probes on transformed fixture boxes (translate, scale, rotate, origin, bad).
if [ -f "$HERE/harness_css_xform.c" ]; then
    $CC -o "$HOME/harness-out/css_xform" "$HERE/harness_css_xform.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: css_xform"; fail=1; }
    echo "--- css_xform"
    qemu-aarch64-static "$HOME/harness-out/css_xform" "$HERE/pages" || fail=1
fi

# CSS grid: fixed / `fr` / `repeat()` tracks, explicit px row tracks, separate
# row/column gaps, row-major auto placement, nested grids and stretched item
# boxes are checked against exact frag rects plus one sampled fill per cell.
if [ -f "$HERE/harness_grid.c" ]; then
    $CC -o "$HOME/harness-out/grid" "$HERE/harness_grid.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: grid"; fail=1; }
    echo "--- grid"
    qemu-aarch64-static "$HOME/harness-out/grid" "$HERE/pages" || fail=1
fi

# CSS transitions: a deterministic clock drives background-colour, opacity,
# delay, cubic-bezier, retargeting and transform timelines and the painted
# pixels are sampled at start/mid/end. The harness answers SYS_UPTIME itself.
if [ -f "$HERE/harness_transition.c" ] && [ -f "$HERE/pages/transition_color.html" ]; then
    $CC -o "$HOME/harness-out/transition" "$HERE/harness_transition.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: transition"; fail=1; }
    echo "--- transition"
    qemu-aarch64-static "$HOME/harness-out/transition" "$HERE/pages" || fail=1
fi

# JS DOM and events: scripts query, create and mutate elements, and an onclick
# handler runs through Engine::dispatch_click. Needs the FS bridge because the
# page is loaded through the real engine.
if [ -f "$HERE/harness_dom.c" ]; then
    $CC -o "$HOME/harness-out/dom" "$HERE/harness_dom.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: dom"; fail=1; }
    echo "--- dom"
    qemu-aarch64-static "$HOME/harness-out/dom" "$HERE/pages/js_dom.html" || fail=1
fi

# Parallel async fetch slots: slot 0 stays compatible with the legacy entry
# points, and two overlapping downloads keep independent progress words.
if [ -f "$HERE/harness_fetch_slots.c" ]; then
    $CC -o "$HOME/harness-out/fetch_slots" "$HERE/harness_fetch_slots.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: fetch_slots"; fail=1; }
    echo "--- fetch_slots"
    qemu-aarch64-static "$HOME/harness-out/fetch_slots" || fail=1
fi

# srcset / sizes candidate selection (pure logic; no filesystem bridge).
if [ -s "$HERE/harness_srcset.c" ]; then
    $CC -o "$HOME/harness-out/srcset" "$HERE/harness_srcset.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: srcset"; fail=1; }
    echo "--- srcset"
    qemu-aarch64-static "$HOME/harness-out/srcset" || fail=1
fi
# Interactive CSS states and the selector subset real pages rely on: `:active`
# while a link is pressed, `:focus`/`:focus-within`, child/adjacent/general
# sibling combinators, structural pseudo-classes and attribute selectors.
if [ -f "$HERE/harness_state.c" ]; then
    $CC -o "$HOME/harness-out/state" "$HERE/harness_state.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: state"; fail=1; }
    echo "--- state"
    qemu-aarch64-static "$HOME/harness-out/state" "$HERE/pages/interactive.html" || fail=1
fi

# Static memory budget of the browser: per-subsystem bytes measured from the
# real struct sizes (kimi_test_mem), not estimated.
if [ -f "$HERE/harness_memory.c" ]; then
    $CC -o "$HOME/harness-out/memory" "$HERE/harness_memory.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: memory"; fail=1; }
    echo "--- memory"
    qemu-aarch64-static "$HOME/harness-out/memory" || fail=1
fi

# Modern CSS selectors and at-rules: @supports, :is()/:where()/:not() lists,
# calc()/min()/max()/clamp() with var(), and inline onclick handlers. Pure
# logic plus the engine: it brings its own syscall stubs and does not link the
# filesystem bridge.
if [ -f "$HERE/harness_css_extra.c" ]; then
    $CC -o "$HOME/harness-out/css_extra" "$HERE/harness_css_extra.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: css_extra"; fail=1; }
    echo "--- css extra"
    qemu-aarch64-static "$HOME/harness-out/css_extra" "$HERE" || fail=1
fi

# Painting extras: object-fit/object-position, background-size/repeat/position,
# box-shadow (offset, blur, spread, inset, rgb()/hex/named/stylesheet),
# opacity, and text-decoration overline/line-through. Brings its own syscall
# stubs and reads the page with stdio, so it does not link the FS bridge.
if [ -f "$HERE/harness_paint_extra.c" ] && [ -f "$HERE/pages/paint_extras.html" ]; then
    $CC -o "$HOME/harness-out/paint_extra" "$HERE/harness_paint_extra.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: paint_extra"; fail=1; }
    echo "--- paint_extra"
    qemu-aarch64-static "$HOME/harness-out/paint_extra" "$HERE/pages/paint_extras.html" || fail=1
fi

# CSS gradients: linear (angle / side / corner / multi-stop) and radial
# (circle / ellipse, at-position) boxes are sampled through the real renderer;
# unsupported syntax must fall back to the background colour.
if [ -f "$HERE/harness_grad.c" ] && [ -f "$HERE/pages/grad_linear.html" ]; then
    $CC -o "$HOME/harness-out/grad" "$HERE/harness_grad.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: grad"; fail=1; }
    echo "--- grad"
    qemu-aarch64-static "$HOME/harness-out/grad" "$HERE/pages" || fail=1
fi

# Zoom model: 980 for desktop designs, 340 CSS px mobile viewport for
# width=device-width pages, tap toggling between fit and 100%. Reads pages with
# stdio and pulls in the whole engine, so it links the FS bridge for the syscall
# stubs the library needs.
if [ -f "$HERE/harness_zoommodel.c" ]; then
    $CC -o "$HOME/harness-out/zoommodel" "$HERE/harness_zoommodel.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: zoommodel"; fail=1; }
    echo "--- zoommodel"
    for p in viewport_none.html viewport_device.html; do
        qemu-aarch64-static "$HOME/harness-out/zoommodel" "$HERE/pages/$p" || fail=1
    done
fi

# External scripts: `<script src>` is fetched and executed in document order
# before the inline script that follows it, a 404 counts as done so the next
# script still runs, and `type="module"` is skipped. Needs the FS bridge for the
# script file under /disk.
if [ -f "$HERE/harness_scriptsrc.c" ]; then
    $CC -o "$HOME/harness-out/scriptsrc" "$HERE/harness_scriptsrc.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: scriptsrc"; fail=1; }
    echo "--- scriptsrc"
    qemu-aarch64-static "$HOME/harness-out/scriptsrc" "$HERE" "$ROOT" || fail=1
fi

# fetch()/XMLHttpRequest: a JSON body reaches a `.then` chain and mutates the
# DOM, failures reject, cross-origin is blocked, and XHR fires onload. Needs the
# FS bridge because the fixtures live under /disk.
if [ -f "$HERE/harness_jsfetch.c" ]; then
    $CC -o "$HOME/harness-out/jsfetch" "$HERE/harness_jsfetch.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: jsfetch"; fail=1; }
    echo "--- jsfetch"
    qemu-aarch64-static "$HOME/harness-out/jsfetch" "$HERE" "$ROOT" || fail=1
fi

# Web storage and cookies: localStorage survives a reload and a restart,
# sessionStorage only survives a navigation, the quota evicts oldest-first, and
# cookies persist and ride same-origin fetches only. Needs the FS bridge for
# /disk/web.
if [ -f "$HERE/harness_storage.c" ]; then
    $CC -o "$HOME/harness-out/storage" "$HERE/harness_storage.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: storage"; fail=1; }
    echo "--- storage"
    qemu-aarch64-static "$HOME/harness-out/storage" "$HERE" "$ROOT" || fail=1
fi

# Photos: the gallery probe scans /disk/photo_probe, decodes an embedded 8x8
# PNG and checks the thumbnail ring and the viewer counter. Needs the FS
# bridge because the synthetic folder lives under the harness root.
if [ -f "$HERE/harness_photos.c" ]; then
    $CC -o "$HOME/harness-out/photos" "$HERE/harness_photos.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: photos"; fail=1; }
    echo "--- photos"
    qemu-aarch64-static "$HOME/harness-out/photos" "$HERE" "$ROOT" || fail=1
fi

# Settings pages: the store round trip plus the Wi-Fi / Bluetooth / Display /
# About sheets, drawn into PPMs under the harness root.
if [ -f "$HERE/harness_settings.c" ]; then
    $CC -o "$HOME/harness-out/settings" "$HERE/harness_settings.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: settings"; fail=1; }
    echo "--- settings"
    rm -rf "$HOME/settings-root"
    mkdir -p "$HOME/settings-root"
    qemu-aarch64-static "$HOME/harness-out/settings" "$HOME/settings-root" || fail=1
fi

# Theme store packs: built-in apply + persist, dual KimiOS/Lively ZIP export &
# overwrite, inbox roundtrip, standalone Lively picture import & rejection.
if [ -f "$HERE/harness_packs.c" ]; then
    $CC -o "$HOME/harness-out/packs" "$HERE/harness_packs.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: packs"; fail=1; }
    echo "--- packs"
    rm -rf "$HOME/packs-root"
    mkdir -p "$HOME/packs-root"
    qemu-aarch64-static "$HOME/harness-out/packs" "$HOME/packs-root" || fail=1
fi

# Maps interaction regressions: double tap zooms, a drag cancels an armed tap,
# `recentre` follows the OS fix, edge taps resolve at the tapped point, and
# `busy` reports tiles that are still owed so the host keeps repainting.
if [ -f "$HERE/map_bugs.c" ]; then
    $CC -o "$HOME/harness-out/map_bugs" "$HERE/map_bugs.c" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: map_bugs"; fail=1; }
    echo "--- map_bugs"
    qemu-aarch64-static "$HOME/harness-out/map_bugs" || fail=1
fi

# Notes: the in-memory probe bits plus the real /disk/notes round trip through
# the filesystem bridge (create, save, list, load, edit under a new name,
# delete, and no leftover .new staging file).
if [ -f "$HERE/harness_notes.c" ]; then
    $CC -o "$HOME/harness-out/notes" "$HERE/harness_notes.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: notes"; fail=1; }
    echo "--- notes"
    rm -rf "$HOME/notes-root"
    qemu-aarch64-static "$HOME/harness-out/notes" "$HOME/notes-root" || fail=1
fi

# Heading measurement: layout's CSS-px advance and the painter's device-px
# advance must agree (within 1 px) for a heading string at 22/33/36 px, i.e.
# across the 20 px face switch, at the page's own zoom.
if [ -f "$HERE/harness_measure.c" ] && [ -f "$HERE/pages/measure_heading.html" ]; then
    $CC -o "$HOME/harness-out/measure" "$HERE/harness_measure.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: measure"; fail=1; }
    echo "--- measure 1:1"
    qemu-aarch64-static "$HOME/harness-out/measure" "$HERE/pages/measure_heading.html" || fail=1
    echo "--- measure zoomed"
    qemu-aarch64-static "$HOME/harness-out/measure" "$HERE/pages/viewport_device.html" || fail=1
fi

# Regression pages: `:not(:defined)` must not hide a page, a bare-declaration
# @supports body must not recurse, and grid cells must sit side by side.
if [ -f "$HERE/harness_regress.c" ]; then
    $CC -o "$HOME/harness-out/regress" "$HERE/harness_regress.c" "$FS" "$STUB" "$LIB" \
        -lpthread -lm -static || { echo "LINK FAILED: regress"; fail=1; }
    echo "--- regress defined"
    qemu-aarch64-static "$HOME/harness-out/regress" defined "$HERE/pages/defined_sel.html" || fail=1
    echo "--- regress supports"
    qemu-aarch64-static "$HOME/harness-out/regress" supports "$HERE/pages/supports_bare.html" || fail=1
    echo "--- regress grid"
    qemu-aarch64-static "$HOME/harness-out/regress" grid "$HERE/pages/grid_reflow.html" || fail=1
fi
echo "HARNESS_EXIT=$fail"
exit $fail