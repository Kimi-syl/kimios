#!/bin/bash
# Build the guest browser renderer (`kimi-mb`) for both ABIs and pack it into
# the APK asset `android/assets/kimi-mb.tar.gz`.
#
# The renderer is vendored MiniBrowser (MIT, see user/third_party/minibrowser):
# the shell runs it as a guest program, it renders one page to one RGBA frame
# and exits. Its sources live in the repo, but the crate dependencies (html5ever
# taffy tiny-skia serde_json ...) come from crates.io, so the first run needs
# network.
#
# WSL: build outside /mnt/c. Cross-linking aarch64 needs the Fedora sysroot:
#   sudo dnf install gcc-aarch64-linux-gnu sysroot-aarch64-fc44-glibc
# and the rust target:
#   rustup target add aarch64-unknown-linux-gnu
#
# Usage:  wsl bash /mnt/c/Users/Siu/Documents/kimios/tools/host/pack-guest.sh
set -e

export HOME=${HOME:-/home/kimi}
export PATH="$HOME/.cargo/bin:$PATH"
REPO=/mnt/c/Users/Siu/Documents/kimios
BUILD=${KIMIOS_GUEST_BUILD:-$HOME/kimi-mb-build}

command -v cargo >/dev/null || { echo "FATAL: cargo not on PATH (export PATH=\$HOME/.cargo/bin:\$PATH)"; exit 1; }

echo "== staging sources in $BUILD"
rm -rf "$BUILD"
mkdir -p "$BUILD"
cp -r "$REPO/user/third_party/kimi-mb" "$BUILD/kimi-mb"
mkdir -p "$BUILD/minibrowser"
cp -r "$REPO/user/third_party/minibrowser/mb-core" "$BUILD/minibrowser/mb-core"
cp "$REPO/user/third_party/minibrowser/LICENSE" "$BUILD/minibrowser/LICENSE"
printf '[workspace]\nmembers = ["kimi-mb", "minibrowser/mb-core"]\nresolver = "2"\n' > "$BUILD/Cargo.toml"

cd "$BUILD"
echo "== x86_64 static"
RUSTFLAGS="-C target-feature=+crt-static" \
    cargo build --release -p kimi-mb --target x86_64-unknown-linux-gnu

A64=""
if rustup target list --installed | grep -qx aarch64-unknown-linux-gnu; then
    if [ -d /usr/aarch64-redhat-linux/sys-root/fc44 ]; then
        # Fedora's cross gcc asks for -lgcc_s/-lgcc_eh/-latomic_asneeded which
        # the static sysroot does not ship; strip them and take libgcc.a.
        cat > "$BUILD/aarch64-gcc" <<'EOF'
#!/bin/bash
new=()
for a in "$@"; do case "$a" in -lgcc_s|-lgcc_eh|-lgcc) continue ;; esac; new+=("$a"); done
exec aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44 "${new[@]}" /usr/lib/gcc/aarch64-linux-gnu/*/libgcc.a
EOF
        chmod +x "$BUILD/aarch64-gcc"
        echo "== aarch64 static"
        CC_aarch64_unknown_linux_gnu="$BUILD/aarch64-gcc" \
        CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="$BUILD/aarch64-gcc" \
        RUSTFLAGS="-C target-feature=+crt-static" \
            cargo build --release -p kimi-mb --target aarch64-unknown-linux-gnu
        A64=target/aarch64-unknown-linux-gnu/release/kimi-mb
    else
        echo "!! skipping aarch64: /usr/aarch64-redhat-linux/sys-root/fc44 is missing"
    fi
else
    echo "!! skipping aarch64: rustup target aarch64-unknown-linux-gnu is missing"
fi

echo "== packing"
STAGE="$BUILD/stage"
rm -rf "$STAGE"; mkdir -p "$STAGE/usr/bin"
cp target/x86_64-unknown-linux-gnu/release/kimi-mb "$STAGE/usr/bin/kimi-mb-x86_64"
[ -n "$A64" ] && cp "$A64" "$STAGE/usr/bin/kimi-mb-aarch64"
chmod 755 "$STAGE/usr/bin/"*
# Drop the symbol tables: the guest is shipped in the APK asset, so size matters
# and the binaries are never debugged on the device.
strip "$STAGE/usr/bin/kimi-mb-x86_64" 2>/dev/null || true
[ -n "$A64" ] && { aarch64-linux-gnu-strip "$STAGE/usr/bin/kimi-mb-aarch64" 2>/dev/null || true; }
ls -l "$STAGE/usr/bin/"
tar -czf "$REPO/android/assets/kimi-mb.tar.gz" -C "$STAGE" usr
ls -l "$REPO/android/assets/kimi-mb.tar.gz"
tar -tzvf "$REPO/android/assets/kimi-mb.tar.gz"
echo "PACK_GUEST_DONE"