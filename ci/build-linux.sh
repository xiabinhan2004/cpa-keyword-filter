#!/usr/bin/env bash
set -euo pipefail

case "$ARCH:$RUST_TARGET:$EXPECTED_MACHINE" in
  amd64:x86_64-unknown-linux-gnu:x86_64|arm64:aarch64-unknown-linux-gnu:aarch64) ;;
  *) echo "Unsupported architecture configuration" >&2; exit 1 ;;
esac
test "$(uname -m)" = "$EXPECTED_MACHINE"

cargo fetch --locked
metadata="$(cargo metadata --format-version 1 --no-deps --locked)"
version="$(jq -er '.packages | if length == 1 then .[0].version else error("expected exactly one package") end' <<<"$metadata")"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
  echo "Cargo version must have three numeric components: $version" >&2
  exit 1
}
target_directory="$(jq -er '.target_directory | select(type == "string" and length > 0)' <<<"$metadata")"
[[ "$target_directory" == /* ]] || {
  echo "Cargo target directory must be an absolute path" >&2
  exit 1
}
event_name="${EVENT_NAME:-local}"
ref="${REF:-}"
ref_name="${REF_NAME:-}"
if [[ "$event_name" == push && "$ref" == refs/tags/* ]]; then
  [[ "$ref_name" == "v$version" ]] || {
    echo "Release tag must match Cargo.toml version v$version" >&2
    exit 1
  }
  repository="$(jq -er '.packages | if length == 1 then (.[0].repository // "") else error("expected exactly one package") end' <<<"$metadata")"
  [[ -n "$repository" && "$repository" != *"/OWNER/"* ]] || {
    echo "Cargo.toml repository must be replaced with the real repository before release" >&2
    exit 1
  }
fi
cargo test --locked --target "$RUST_TARGET"
cargo build --locked --release --target "$RUST_TARGET"

library="$target_directory/$RUST_TARGET/release/libcpa_keyword_filter.so"
test -f "$library"
rm -rf dist package
mkdir -p dist package
cc -std=c11 -Wall -Wextra -Werror -O2 ci/smoke.c -ldl -o package/keyword-filter-smoke
install -m 755 "$library" package/keyword-filter.so
printf '%s\n' "$version" > package/version.txt
archive="keyword-filter_${version}_linux_${ARCH}.zip"
(cd package && zip -q "../dist/$archive" keyword-filter.so)
[[ "$(unzip -Z -1 "dist/$archive")" == keyword-filter.so ]]
unzip -p "dist/$archive" keyword-filter.so > package/validated-keyword-filter.so
cmp "$library" package/validated-keyword-filter.so
