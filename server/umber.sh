#!/usr/bin/env bash
# Puts the `umber` binary of the version the server is built on, which prepares the database, into <directory>.
set -euo pipefail
version=$(sed -n 's/^umber-backend = "=\(.*\)"$/\1/p' "$(dirname "$0")/Cargo.toml")
sha256=56b12dd36b00b4a8733b5d89cd6432c279570a520df2cf84dca2fef780686cb0
archive=$(mktemp)
trap 'rm -f "$archive"' EXIT
curl -fsSL --retry 3 "https://github.com/thisismydesign/umber/releases/download/v$version/umber-x86_64-linux.tar.gz" -o "$archive"
echo "$sha256  $archive" | sha256sum -c --quiet -
mkdir -p "$1"
# Dated now, so that run.sh sees whether it is older than this file.
tar -xmzf "$archive" -C "$1"
