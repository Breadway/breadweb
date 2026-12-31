#!/usr/bin/env bash
# Stages a release build in the layout that bakery publishes.
# Usage: scripts/stage-bakery.sh [OUTPUT_DIR] [CARGO_TARGET_DIR]
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-dist}
target=${2:-target}
release="$target/release"

if [[ ! -x "$release/breadweb" || ! -x "$release/breadweb-vault" ]]; then
    echo "stage-bakery: build the release workspace first ($release/breadweb and breadweb-vault)" >&2
    exit 1
fi
for f in libcef.so resources.pak chrome_100_percent.pak chrome_200_percent.pak \
    icudtl.dat v8_context_snapshot.bin libvk_swiftshader.so libvulkan.so.1 \
    vk_swiftshader_icd.json locales; do
    if [[ ! -e "$release/$f" ]]; then
        echo "stage-bakery: missing CEF runtime file $release/$f" >&2
        exit 1
    fi
done

rm -rf "$out"
mkdir -p "$out"
cp "$release/breadweb" "$out/breadweb-x86_64"
cp "$release/breadweb-vault" "$out/breadweb-vault-x86_64"
strip "$out/breadweb-x86_64" "$out/breadweb-vault-x86_64" 2>/dev/null || true
# CEF always reads these two from the module directory, so bakery must
# install them beside the browser binary rather than only in share/breadweb.
cp "$release/icudtl.dat" "$out/icudtl.dat"
cp "$release/v8_context_snapshot.bin" "$out/v8_context_snapshot.bin"
for f in "$out"/breadweb-x86_64 "$out"/breadweb-vault-x86_64 "$out"/icudtl.dat "$out"/v8_context_snapshot.bin; do
    sha256sum "$f" | awk '{print $1}' > "$f.sha256"
done
tar -czf "$out/breadweb-data.tar.gz" -C "$release" \
    libcef.so chrome_100_percent.pak chrome_200_percent.pak \
    icudtl.dat resources.pak v8_context_snapshot.bin \
    libvk_swiftshader.so libvulkan.so.1 vk_swiftshader_icd.json \
    chrome-sandbox locales LICENSE.txt CREDITS.html
cp bakery.toml LICENSE THIRD_PARTY_NOTICES.txt data/breadweb.desktop "$out/"
ls -lh "$out"
