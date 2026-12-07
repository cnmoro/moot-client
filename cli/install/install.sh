#!/bin/sh
# Moot CLI installer. Usage: curl -fsSL {{BASE}}/install.sh | sh -s -- [moot command...]
# Downloads the binary for this OS/arch, checks it against SHA256SUMS and puts it in ~/.moot/bin.
# No sudo, no changes outside ~/.moot. Source: https://github.com/cnmoro/moot-client
set -eu
BASE="{{BASE}}"
DIR="${MOOT_HOME:-$HOME/.moot}/bin"
os=$(uname -s)
arch=$(uname -m)
case "$os" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  MINGW*|MSYS*|CYGWIN*) echo "On Windows use: powershell -c \"irm $BASE/install.ps1 | iex\"" >&2; exit 1 ;;
  *) echo "moot: unsupported OS: $os" >&2; exit 1 ;;
esac
case "$arch" in
  x86_64|amd64) arch=x64 ;;
  aarch64|arm64) arch=arm64 ;;
  *) echo "moot: unsupported architecture: $arch" >&2; exit 1 ;;
esac
target="moot-$os-$arch"
fetch() {
  if command -v curl >/dev/null 2>&1; then curl -fsSL "$1" -o "$2"
  elif command -v wget >/dev/null 2>&1; then wget -qO "$2" "$1"
  else echo "moot: curl or wget is required" >&2; exit 1; fi
}
sha() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$DIR"
fetch "$BASE/dl/SHA256SUMS" "$tmp/SHA256SUMS"
expected=$(grep " $target$" "$tmp/SHA256SUMS" | cut -d' ' -f1 || true)
if [ -z "$expected" ]; then
  echo "moot: binary $target is not available on this server" >&2
  exit 1
fi
if [ -x "$DIR/moot" ] && [ "$(sha "$DIR/moot")" = "$expected" ]; then
  :
else
  fetch "$BASE/dl/$target" "$tmp/moot"
  if [ "$(sha "$tmp/moot")" != "$expected" ]; then
    echo "moot: checksum mismatch; download aborted" >&2
    exit 1
  fi
  chmod +x "$tmp/moot"
  mv "$tmp/moot" "$DIR/moot"
fi
echo "moot installed at $DIR/moot (use this path in the next commands)" >&2
if [ $# -gt 0 ]; then
  exec "$DIR/moot" "$@"
fi
