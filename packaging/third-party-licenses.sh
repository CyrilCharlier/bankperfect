#!/usr/bin/env bash
# Écrit les licences des composants liés dans l'exécutable (crates, Luau, zstd,
# polices), à joindre à chaque archive :
#   ./packaging/third-party-licenses.sh [FICHIER]
# Demande cargo-about (cargo install cargo-about --locked --features cli) et jq.
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-THIRD-PARTY-LICENSES.txt}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

cargo about generate --locked --fail -m crates/bp-app/Cargo.toml \
  packaging/licenses/about.hbs -o "$tmp/crates.txt"

# Dossier des sources d'une crate, dans la version liée à BankPerfect.
cargo metadata --format-version 1 --locked > "$tmp/metadata.json"
crate_dir() {
  local dir
  dir="$(jq -r --arg n "$1" '.packages[] | select(.name == $n) | .manifest_path' "$tmp/metadata.json" | head -n 1)"
  [[ -n "$dir" ]] || { echo "crate introuvable : $1" >&2; exit 1; }
  dirname "${dir//\\//}"
}
section() {
  [[ -s "$2" ]] || { echo "licence introuvable : $2" >&2; exit 1; }
  printf '%s\n%s\n%s\n\n' "$(printf '=%.0s' {1..80})" "$1" "$(printf -- '-%.0s' {1..80})"
  cat "$2"
  printf '\n\n'
}

fonts="$(crate_dir epaint_default_fonts)/fonts"
zstd="$(crate_dir zstd-sys)/zstd"
{
  echo "BankPerfect includes the third-party components below, under their own licenses."
  echo "BankPerfect contient les composants tiers ci-dessous, sous leurs propres licences."
  echo
  section "Inter (font / police)" crates/bp-app/assets/fonts/Inter-OFL.txt
  section "Hack (font / police)" "$fonts/Hack-Regular.txt"
  section "Noto Emoji (font / police)" "$fonts/OFL.txt"
  section "Ubuntu Light (font / police)" "$fonts/UFL.txt"
  section "emoji-icon-font (font / police)" "$fonts/emoji-icon-font-mit-license.txt"
  section "Zstandard" "$zstd/LICENSE"
  cat "$tmp/crates.txt"
} > "$out"
echo "$out : $(grep -c '^  - ' "$out") composants."
