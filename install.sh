#!/bin/sh
# Install the fluidbox CLI:
#
#   curl -fsSL https://raw.githubusercontent.com/hrishikeshdkakkad/fluidbox/main/install.sh | sh
#
# macOS and Linux, no sudo. FLUIDBOX_INSTALL_DIR changes where it goes
# (default ~/.local/bin); FLUIDBOX_VERSION picks a release (e.g. 0.9.0).
set -eu

fail() { echo "fluidbox install: $1" >&2; exit 1; }

# Wrapped so that a download cut short runs nothing.
main() {
  repo="https://github.com/hrishikeshdkakkad/fluidbox/releases"
  if [ -n "${FLUIDBOX_VERSION:-}" ]; then
    base="$repo/download/v${FLUIDBOX_VERSION#v}"
  else
    base="$repo/latest/download"
  fi
  base="${FLUIDBOX_DOWNLOAD_BASE:-$base}"
  dir="${FLUIDBOX_INSTALL_DIR:-$HOME/.local/bin}"

  case "$(uname -m)" in
    arm64|aarch64) arch=aarch64 ;;
    x86_64|amd64)  arch=x86_64 ;;
    *) fail "no build for $(uname -m)" ;;
  esac
  case "$(uname -s)" in
    Darwin) target="$arch-apple-darwin" ;;
    Linux)  target="$arch-unknown-linux-musl" ;;
    *) fail "no build for $(uname -s)" ;;
  esac
  file="fluidbox-$target.tar.gz"

  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  curl -fsSL "$base/$file" -o "$tmp/$file" ||
    fail "could not download $base/$file"
  curl -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS" ||
    fail "could not download the checksums"

  want="$(awk -v f="$file" '$2 == f { print $1 }' "$tmp/SHA256SUMS")"
  if command -v sha256sum >/dev/null 2>&1; then
    got="$(sha256sum "$tmp/$file" | awk '{ print $1 }')"
  else
    got="$(shasum -a 256 "$tmp/$file" | awk '{ print $1 }')"
  fi
  [ -n "$want" ] && [ "$want" = "$got" ] || fail "the download does not match its checksum"

  tar -xzf "$tmp/$file" -C "$tmp" fluidbox
  mkdir -p "$dir"
  # Staged beside the target, then renamed: a running CLI is never overwritten.
  cp "$tmp/fluidbox" "$dir/.fluidbox.new"
  chmod 755 "$dir/.fluidbox.new"
  mv "$dir/.fluidbox.new" "$dir/fluidbox"

  echo "installed $dir/fluidbox"
  case ":$PATH:" in
    *":$dir:"*) echo "start with:  fluidbox" ;;
    *) echo "add it to your PATH:  export PATH=\"$dir:\$PATH\"" ;;
  esac
}

main
