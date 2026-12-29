#!/bin/sh
# The steps of the Dockerfile that depend on the target processor.
set -eu
case "${TARGETARCH:-$(dpkg --print-architecture)}" in
  amd64) machine=x86_64 package=x86-64 ;;
  arm64) machine=aarch64 package=aarch64 ;;
  *) echo "unsupported processor: $TARGETARCH" >&2; exit 1 ;;
esac
target=$machine-unknown-linux-gnu

case "$1" in
  prepare)
    rustup target add "$target"
    if [ "$(uname -m)" != "$machine" ]; then
      apt-get update
      apt-get install -y --no-install-recommends "gcc-$package-linux-gnu" "libc6-dev-${TARGETARCH}-cross"
    fi
    ;;
  compile)
    cc=$machine-linux-gnu-gcc
    export "CC_$(echo "$target" | tr - _)=$cc"
    export "CARGO_TARGET_$(echo "$target" | tr a-z- A-Z_)_LINKER=$cc"
    cargo build --release --locked --target "$target" \
      -p evolution-server --bin evolution-server --features native-whatsapp-rust
    mkdir -p /out/data /out/licenses
    cp "target/$target/release/evolution-server" /out/
    cp LICENSE /out/licenses/evolution-rust
    # Most libraries ask that their licence travels with the binary.
    cargo tree --locked --target "$target" -p evolution-server --features native-whatsapp-rust \
      -e normal --prefix none -f '{p}' | awk '{print $1 "-" substr($2, 2)}' | sort -u |
      while read -r crate; do
        for file in /usr/local/cargo/registry/src/*/"$crate"/LICEN[CS]E* /usr/local/cargo/registry/src/*/"$crate"/COPYING*; do
          [ -f "$file" ] && cp "$file" "/out/licenses/$crate-$(basename "$file")"
        done
      done || true
    ;;
esac
