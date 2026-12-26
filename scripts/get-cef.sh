#!/usr/bin/env bash
# Puts the CEF build that breadweb uses where Cargo looks for it. This one has
# the H.264 and AAC codecs, which the official builds leave out.
# To move to another version, change these and the cef crate in Cargo.toml.
set -euo pipefail

version=158.0.7
name=cef_binary_158.0.7+g8900448+chromium-158.0.8127.108_linux64_minimal
sha256=94d7f077a7d2fc670cbe81eb08ea1e110c599e45bc0b3cb60bebadddc9454eb5
release=https://github.com/JoakimCarlsson/hermit-cef/releases/download/158.0.7%2Bg8900448%2Bchromium-158.0.8127.108

root=${CEF_PATH:-$HOME/.cache/breadweb/cef}
# The folder names are the ones that the cef crate expects. If they are wrong,
# it downloads the official build instead, without failing.
target=$root/$version/cef_linux_x86_64
if [ "$(cat "$target/.sha256" 2>/dev/null)" = "$sha256" ]; then
    echo "CEF $version is ready in $root"
    exit 0
fi

mkdir -p "$root/$version"
archive=$root/$name.tar.bz2
if ! echo "$sha256  $archive" | sha256sum --check --status 2>/dev/null; then
    curl --fail --location --output "$archive.part" "$release/${name//+/%2B}.tar.bz2"
    echo "$sha256  $archive.part" | sha256sum --check
    mv "$archive.part" "$archive"
fi

work=$(mktemp -d "$root/unpack.XXXX")
trap 'rm -rf "$work"' EXIT
tar -xjf "$archive" -C "$work"
new=$work/new
mkdir "$new"
cd "$work/$name"
mv Release/* Resources/* include cmake libcef_dll CMakeLists.txt LICENSE.txt CREDITS.html "$new/"
printf '{"type":"minimal","name":"%s.tar.bz2","sha1":"%s"}\n' \
    "$name" "$(sha1sum "$archive" | cut -d' ' -f1)" > "$new/archive.json"
echo "$sha256" > "$new/.sha256"
rm -rf "$target"
mv "$new" "$target"
echo "CEF $version is ready in $root"
