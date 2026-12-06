#!/bin/sh
# Install the latest Tailguard release for macOS or Linux.
#   curl -fsSL https://raw.githubusercontent.com/mahmudsudo/tailguard/main/install.sh | sh
# Set TAILGUARD_REPO=owner/repo to install from a different GitHub repository.
set -eu

REPO="${TAILGUARD_REPO:-mahmudsudo/tailguard}"
DEST="${TAILGUARD_INSTALL_DIR:-$HOME/.local/bin}"

os="$(uname -s)"
arch="$(uname -m)"
case "$os-$arch" in
  Linux-x86_64)  target="x86_64-unknown-linux-gnu" ;;
  Darwin-arm64)  target="aarch64-apple-darwin" ;;
  Darwin-x86_64) target="x86_64-apple-darwin" ;;
  *) echo "No prebuilt download for $os $arch. Build from source: cargo install --path ." >&2; exit 1 ;;
esac

url="https://github.com/$REPO/releases/latest/download/tailguard-$target.tar.gz"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading $url"
curl -fsSL "$url" -o "$tmp/tailguard.tar.gz"
tar -xzf "$tmp/tailguard.tar.gz" -C "$tmp"
mkdir -p "$DEST"
install -m 755 "$tmp/tailguard" "$DEST/tailguard"

echo "Installed to $DEST/tailguard"
case ":$PATH:" in
  *":$DEST:"*) ;;
  *) echo "Add it to your PATH:  export PATH=\"$DEST:\$PATH\"" ;;
esac
echo "Next: run 'tailguard' to open the app, or 'tailguard init' to add your API keys."
