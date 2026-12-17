# MiniBrowser engine (vendored)

Guest renderer used by KimiOS to turn an HTML file into a packed RGBA8 bitmap
inside the Linux VM. Only the `mb-core` engine crate is vendored; the JS engine
(`mb-qjs`) is intentionally not included (NoJs mode only).

## Provenance

- Upstream: https://github.com/VasenevEA/minibrowser (MIT, see `LICENSE`)
- Commit: `e0041d9`
- Imported path: `crates/mb-core` -> `user/third_party/minibrowser/mb-core`

## Local patches

Three minimal patches, each marked `// kimi patch:` in the source and explained
in one line there (26 changed lines in total). Applied to the vendored copy
before the binary is built.

1. `mb-core/src/layout.rs` (inline layout): a leading space on a nested inline
   text box now advances the cursor even at a line start, so fragments like
   `223 points` + `by` or `library` + `(...)` no longer collide
   (`223 pointsbyArqul`).
2. `mb-core/src/css.rs` (UA defaults): `thead/tbody/tfoot/caption` -> `block`,
   `tr` -> `table-row`, `td/th` -> `table-cell` + 1px padding, instead of
   inheriting `display: inline`.
3. `mb-core/src/page.rs` (display mapping): `inline-flex/inline-grid` accepted,
   `table-row` -> flex (a row), `table-cell` -> block, so the cells of a 2-cell
   rank/title row sit side by side instead of stacking.

The engine has no tables: rows are flex rows, cells are block leaves. Long
titles inside a cell do not wrap (the cell is sized to its intrinsic text
width); that was left as-is rather than adding a layout heuristic.

## Regenerating the binary

Needs WSL with the aarch64 static toolchain
(`aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44`,
which has no `libgcc_s`). The wrapper `$HOME/aarch64-gcc` drops
`-lgcc_s/-lgcc_eh/-lgcc` and links `/usr/lib/gcc/aarch64-linux-gnu/16/libgcc.a`.

    export HOME=/home/kimi; export PATH="$HOME/.cargo/bin:$PATH"
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=$HOME/aarch64-gcc
    export CC_aarch64_unknown_linux_gnu=$HOME/aarch64-gcc
    export RUSTFLAGS="-C target-feature=+crt-static"
    cd user/third_party/kimi-mb && cargo build --release --offline \
        --target aarch64-unknown-linux-gnu
    cp target/aarch64-unknown-linux-gnu/release/kimi-mb \
        ../../kimi-gui/assets/kimi-mb-aarch64

The asset is a statically linked, stripped, static-pie ELF; it needs no
libraries, TTY, HOME or network. A host build (`cargo build --release`) is
useful for iterating without qemu:

    qemu-aarch64-static user/kimi-gui/assets/kimi-mb-aarch64 \
        --html page.html --out /tmp/x.rgba --size 480x700 --links /tmp/x.json
