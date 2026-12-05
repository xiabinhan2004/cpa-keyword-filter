#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$repo_root"

: "${TARGET_OS:?TARGET_OS is required}"
: "${ARCH:?ARCH is required}"
: "${RUST_TARGET:?RUST_TARGET is required}"
: "${EXPECTED_MACHINE:?EXPECTED_MACHINE is required}"

case "$TARGET_OS:$ARCH:$RUST_TARGET:$EXPECTED_MACHINE" in
  darwin:amd64:x86_64-apple-darwin:x86_64)
    expected_system="Darwin"
    library_extension="dylib"
    ;;
  darwin:arm64:aarch64-apple-darwin:arm64)
    expected_system="Darwin"
    library_extension="dylib"
    ;;
  freebsd:amd64:x86_64-unknown-freebsd:amd64)
    expected_system="FreeBSD"
    library_extension="so"
    ;;
  *)
    echo "Unsupported native Unix configuration" >&2
    exit 1
    ;;
esac

test "$(uname -s)" = "$expected_system"
test "$(uname -m)" = "$EXPECTED_MACHINE"

command -v jq >/dev/null
command -v zip >/dev/null
command -v unzip >/dev/null
command -v cc >/dev/null

cargo fetch --locked
metadata="$(cargo metadata --format-version 1 --no-deps --locked)"
version="$(jq -er '.packages | if length == 1 then .[0].version else error("expected exactly one package") end' <<<"$metadata")"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
  echo "Cargo version must have three numeric components: $version" >&2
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

target_directory="$(jq -er '.target_directory | select(type == "string" and length > 0)' <<<"$metadata")"
[[ "$target_directory" == /* ]] || {
  echo "Cargo target directory must be an absolute path" >&2
  exit 1
}
library="$target_directory/$RUST_TARGET/release/libcpa_keyword_filter.$library_extension"
[[ -f "$library" ]] || {
  echo "Missing built library: $library" >&2
  exit 1
}

rm -rf -- "$repo_root/dist" "$repo_root/package"
mkdir -p "$repo_root/dist" "$repo_root/package/unpacked"
smoke="$repo_root/package/keyword-filter-smoke"
if [[ "$TARGET_OS" == freebsd ]]; then
  cc -std=c11 -Wall -Wextra -Werror -O2 ci/smoke.c -ldl -o "$smoke"
else
  cc -std=c11 -Wall -Wextra -Werror -O2 ci/smoke.c -o "$smoke"
fi
"$smoke" "$library" "$version"

package_library="package/keyword-filter.$library_extension"
install -m 755 "$library" "$package_library"
archive="dist/keyword-filter_${version}_${TARGET_OS}_${ARCH}.zip"
(
  cd "$repo_root/package"
  zip -q "$repo_root/$archive" "keyword-filter.$library_extension"
)

entries="$(unzip -Z1 "$archive")"
[[ "$entries" == "keyword-filter.$library_extension" ]] || {
  echo "Unexpected ZIP contents: $entries" >&2
  exit 1
}
unzip -q "$archive" -d "$repo_root/package/unpacked"
extracted_library="$repo_root/package/unpacked/keyword-filter.$library_extension"
test -f "$extracted_library"
cmp "$library" "$extracted_library"
"$smoke" "$extracted_library" "$version"
