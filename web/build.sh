#!/bin/zsh
# Build the web demo (wasm32) into an output folder: quiet_md.js, the optimized
# wasm, the parts fetched when first needed (quiet_katex.js, quiet_mermaid.js and their
# wasm), assets-late.bin, fonts/ and index.html. Libraries go into <out>/libraries/ separately
# (web/bundle.py).
# usage: [FAST=1] [SELFHOST=1] web/build.sh <out dir>
# Needs: rustup target wasm32-unknown-unknown, wasm-bindgen-cli matching
# Cargo.lock's wasm-bindgen (WASM_BINDGEN=<path> to override), wasm-opt (binaryen; not with FAST=1),
# and for SELFHOST=1 gzip and brotli, whose .gz and .br the server sends as they are.
set -e
here=${0:A:h}; repo=${here:h}
out=${1:?usage: web/build.sh <out dir>}
mkdir -p "$out"; out=${out:A}
ver=$(grep -A1 '^name = "wasm-bindgen"$' "$repo/Cargo.lock" | sed -n 's/version = "\(.*\)"/\1/p')
wb=${WASM_BINDGEN:-$HOME/.local/wasm-bindgen-$ver/bin/wasm-bindgen}
[ -x "$wb" ] || { echo "need wasm-bindgen $ver: cargo install wasm-bindgen-cli --version $ver --root ~/.local/wasm-bindgen-$ver" >&2; exit 1; }
[[ -n "$FAST" ]] || command -v wasm-opt > /dev/null || { echo "need wasm-opt: install binaryen, or set FAST=1 to skip it" >&2; exit 1; }
if [[ -n "$SELFHOST" ]]; then
  for tool in gzip brotli; do command -v $tool > /dev/null || { echo "need $tool to compress the self-hosted files" >&2; exit 1; }; done
fi
# Two commands, not `wasm-opt … && mv …`: set -e ignores a failure on the left of &&.
optimize() {
  [[ -z "$FAST" ]] || return 0
  wasm-opt -Oz --enable-bulk-memory --enable-simd --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals --enable-reference-types "$1" -o "$1.opt"
  mv "$1.opt" "$1"
}
cd "$repo"
# FAST=1: the everyday release profile and no wasm-opt, for quick rebuilds.
profile=${FAST:+release}; profile=${profile:-web}
features=()
if [[ -n "$SELFHOST" ]]; then
  features=(--features web-library)
  # Apple's clang lacks the WebAssembly target used by sqlite-wasm-rs.
  if [[ -z "$CC_wasm32_unknown_unknown" && $(uname -s) == Darwin ]] && command -v brew > /dev/null; then
    llvm="$(brew --prefix llvm)/bin/clang"
    [[ ! -x "$llvm" ]] || export CC_wasm32_unknown_unknown="$llvm"
  fi
fi
cargo build --locked --profile $profile --target wasm32-unknown-unknown --bin quiet_md ${features[@]}
"$wb" --target web --no-typescript --out-dir "$out" "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/$profile/quiet_md.wasm"
optimize "$out/quiet_md_bg.wasm"
# The parts fetched when first needed (crates/web-parts, src/web_parts.rs): quiet_<part>.js and its wasm.
for part in katex mermaid; do
  cargo build --locked --profile $profile --target wasm32-unknown-unknown -p quiet_web_parts --lib --features $part
  "$wb" --target web --no-typescript --out-name quiet_$part --out-dir "$out" "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/$profile/quiet_web_parts.wasm"
  optimize "$out/quiet_${part}_bg.wasm"
done
# What the first screen doesn't draw (build.rs LATE), fetched after it.
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/$profile/assets-late.bin" "$out/"
# The guides' words, all a first visit waits for (their pictures are in assets-late.bin).
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/$profile/guides.bin" "$out/"
# The interface's other languages, one file each, fetched for the language in use (src/l10n.rs).
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/$profile/"l10n-*.bin "$out/"
mkdir -p "$out/fonts" "$out/libraries"
cp "$here"/fonts/* "$out/fonts/"
cp "$here/favicon.ico" "$here/favicon.png" "$here/apple-touch-icon.png" "$out/"
cp "$here/index.html" "$out/"
if [[ -n "$SELFHOST" ]]; then
  sed 's@<!-- self-host configuration -->@<script>window.QUIET_SELFHOST = true;</script>@' "$here/index.html" > "$out/index.html"
  cp "$here/qingyu.html" "$out/"
  packed=("$out"/*.wasm(N) "$out"/*.js(N) "$out"/*.bin(N) "$out"/fonts/*.ttf(N))
  gzip -9 -k -f $packed
  # Browsers ask for Brotli only over HTTPS and on localhost; the rest get the gzip.
  brotli -q ${${FAST:+5}:-11} --lgwin=24 -k -f $packed
fi
ls -la "$out/quiet_md_bg.wasm"
