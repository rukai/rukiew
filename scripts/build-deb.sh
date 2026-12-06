#!/usr/bin/env bash
# Build a .deb that installs the rukiew web GUI to /usr/bin and runs it as a systemd user service.
# The package lands in target/debian/.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
ROOT=$(pwd)

VERSION=$(cargo metadata --no-deps --format-version 1 \
    | grep -o '"name":"rukiew","version":"[^"]*"' | sed 's/.*"version":"\([^"]*\)"/\1/')
ARCH=$(dpkg --print-architecture)
PKG="rukiew_${VERSION}_${ARCH}"
OUT_DIR="$ROOT/target/debian"
STAGE="$OUT_DIR/$PKG"
DEB="$OUT_DIR/$PKG.deb"

echo "Building rukiew $VERSION for $ARCH"
cargo build --release --locked -p rukiew

rm -rf "$STAGE"
install -Dm755 target/release/rukiew "$STAGE/usr/bin/rukiew"
strip --strip-unneeded "$STAGE/usr/bin/rukiew" 2>/dev/null || true
install -Dm644 packaging/deb/rukiew.service "$STAGE/usr/lib/systemd/user/rukiew.service"
install -Dm644 readme.md "$STAGE/usr/share/doc/rukiew/readme.md"
install -Dm755 packaging/deb/postinst "$STAGE/DEBIAN/postinst"
install -Dm755 packaging/deb/prerm "$STAGE/DEBIAN/prerm"

INSTALLED_SIZE=$(du -sk --exclude=DEBIAN "$STAGE" | cut -f1)
cat > "$STAGE/DEBIAN/control" <<CONTROL
Package: rukiew
Version: $VERSION
Architecture: $ARCH
Maintainer: rukiew developers <noreply@github.com>
Installed-Size: $INSTALLED_SIZE
Depends: libc6, libgcc-s1, git, systemd
Recommends: gh
Section: devel
Priority: optional
Homepage: https://github.com/rukai/rukiew
Description: structural review tool for rust
 A local web GUI for reviewing pull requests in a high level structural format.
 Runs as a systemd user service serving http://127.0.0.1:34195/
CONTROL

dpkg-deb --root-owner-group --build "$STAGE" "$DEB" >/dev/null
echo
echo "Built $DEB"
echo
echo "Install it with:"
echo "  sudo apt install --reinstall --allow-downgrades -y $DEB"
