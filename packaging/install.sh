#!/bin/sh
# Builds Codetta and installs it for this user, so it starts without a terminal.
# Run it again to update. `--build-only` leaves the result in target/package.
set -eu
cd "$(dirname "$0")/.."

out=target/package
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)

if [ "${1:-}" != --build-only ] && pgrep -x codetta >/dev/null; then
    echo "Quit Codetta first. It may be playing with its window closed." >&2
    exit 1
fi

cargo build --release --locked
rm -rf "$out"
mkdir -p "$out"

if [ "$(uname)" = Darwin ]; then
    app=$out/Codetta.app
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp target/release/codetta "$app/Contents/MacOS/codetta"
    cp packaging/codetta.icns "$app/Contents/Resources/"
    sed "s/@VERSION@/$version/" packaging/Info.plist >"$app/Contents/Info.plist"
    # Signed for this machine only. There is no developer certificate.
    codesign --force --sign - "$app"
    [ "${1:-}" = --build-only ] && exit
    mkdir -p "$HOME/Applications"
    rm -rf "$HOME/Applications/Codetta.app"
    cp -R "$app" "$HOME/Applications/"
    echo "Installed $HOME/Applications/Codetta.app"
else
    data=${XDG_DATA_HOME:-$HOME/.local/share}
    bin=$HOME/.local/bin
    cp target/release/codetta packaging/codetta.svg "$out/"
    # Not every desktop looks for programs in ~/.local/bin.
    sed "s|@BIN@|$bin/codetta|" packaging/codetta.desktop >"$out/codetta.desktop"
    [ "${1:-}" = --build-only ] && exit
    install -Dm755 "$out/codetta" "$bin/codetta"
    install -Dm644 "$out/codetta.svg" "$data/icons/hicolor/scalable/apps/codetta.svg"
    install -Dm644 "$out/codetta.desktop" "$data/applications/codetta.desktop"
    echo "Installed $bin/codetta and its launcher entry"
fi
