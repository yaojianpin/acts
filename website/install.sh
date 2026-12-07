#!/bin/sh
# Acts installer: downloads the acts-server and acts-cli binaries from the
# project's GitHub Releases (built by .github/workflows/release.yml) and
# installs them into ACTS_INSTALL_DIR (default: ~/.local/bin).
#
#   curl -fsSL https://yaojianpin.github.io/acts/install.sh | sh
#
# Overrides:
#   ACTS_VERSION=v0.26.0            pin a release (default: latest)
#   ACTS_INSTALL_DIR=/usr/local/bin install location
set -eu

REPO=yaojianpin/acts
INSTALL_DIR=${ACTS_INSTALL_DIR:-"${HOME:-$PWD}/.local/bin"}

# --- platform -> release target (the release workflow's matrix) ---
os=$(uname -s)
machine=$(uname -m)
case "$os" in
  Darwin)
    case "$machine" in
      arm64|aarch64) target=macos-aarch64 ;;
      x86_64) target=macos-x86_64 ;;
      *) echo "unsupported macOS architecture: $machine" >&2; exit 1 ;;
    esac
    ;;
  Linux)
    case "$machine" in
      x86_64|amd64) target=linux-x86_64 ;;
      *) echo "no prebuilt Linux binary for $machine; build from source instead:" >&2
         echo "  cargo install acts-server acts-cli" >&2
         exit 1 ;;
    esac
    ;;
  *)
    echo "no install script for \"$os\"; download the archive manually:" >&2
    echo "  https://github.com/$REPO/releases/latest" >&2
    exit 1
    ;;
esac

# --- resolve the release version ---
if [ -n "${ACTS_VERSION:-}" ]; then
  version=${ACTS_VERSION#v}
else
  version=$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
    | sed -n 's/.*"tag_name": *"v\([^"]*\)".*/\1/p')
fi
[ -n "$version" ] || { echo "could not resolve the latest release version" >&2; exit 1; }

archive="acts-${version}-${target}.tar.gz"
base="https://github.com/$REPO/releases/download/v${version}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

echo "==> downloading $archive"
curl -fsSL -o "$tmp/$archive" "$base/$archive"

# --- integrity against the release's SHA256SUMS ---
echo "==> verifying checksum"
curl -fsSL -o "$tmp/SHA256SUMS" "$base/SHA256SUMS"
grep "  ${archive}\$" "$tmp/SHA256SUMS" > "$tmp/expected.txt"
[ -s "$tmp/expected.txt" ] || { echo "checksum line not found for $archive" >&2; exit 1; }
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$tmp" && sha256sum -c -) < "$tmp/expected.txt"
else
  (cd "$tmp" && shasum -a 256 -c -) < "$tmp/expected.txt"
fi

# --- unpack and install ---
tar -xzf "$tmp/$archive" -C "$tmp"
mkdir -p "$INSTALL_DIR"
for bin in acts-server acts-cli; do
  mv "$tmp/$bin" "$INSTALL_DIR/$bin"
done
chmod +x "$INSTALL_DIR/acts-server" "$INSTALL_DIR/acts-cli"

echo "==> installed acts $version ($target) to $INSTALL_DIR"
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *) echo "    add it to PATH first:  export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
esac
