#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Packs target/release/unlist into dist/: a .deb for Debian, Ubuntu and their relatives, and a .tar.gz
# for everything else. Usage: packaging/linux.sh [path of the program]
set -eu
cd "$(dirname "$0")/.."
program=${1:-target/release/unlist}
version=$("$program" --version | cut -d' ' -f2)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p dist

fill() { # the files as they lie below /usr
    install -Dm755 "$program" "$1/bin/unlist"
    install -Dm644 packaging/unlist.desktop "$1/share/applications/unlist.desktop"
    install -Dm644 packaging/unlist.svg "$1/share/icons/hicolor/scalable/apps/unlist.svg"
    install -Dm644 LICENSE "$1/share/doc/unlist/copyright"
    install -Dm644 THIRD-PARTY-NOTICES-RUST.txt "$1/share/doc/unlist/THIRD-PARTY-NOTICES-RUST.txt"
}

fill "$work/deb/usr"
mkdir "$work/deb/DEBIAN"
# "~" sorts a beta before the release that follows it.
cat > "$work/deb/DEBIAN/control" <<CONTROL
Package: unlist
Version: $(echo "$version" | sed 's/-/~/')
Architecture: $(dpkg --print-architecture)
Maintainer: The Unlist contributors <none@unlist.invalid>
Section: utils
Priority: optional
Installed-Size: $(du -sk "$work/deb/usr" | cut -f1)
Depends: libc6 (>= $(objdump -T "$program" | grep -oE 'GLIBC_[0-9.]+' | sort -uV | tail -1 | cut -d_ -f2)), libwebkit2gtk-4.1-0, libgtk-3-0t64 | libgtk-3-0
Recommends: xdg-utils
Homepage: https://github.com/Hjiaky/Unlist
Description: get your personal data removed from the organizations that hold it
 Finds out from your mail who holds data about your household, asks them to
 show and delete it, and keeps track of the deadlines. Nothing is sent before
 you approve it.
CONTROL
dpkg-deb --root-owner-group --build "$work/deb" "dist/unlist_${version}_$(dpkg --print-architecture).deb"

name=unlist-$version-linux-$(uname -m)
fill "$work/$name"
tar -C "$work" --owner=0 --group=0 -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum -- * > SHA256SUMS)
