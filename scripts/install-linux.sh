#!/bin/sh
# Instala Joelive para el usuario actual: icono, acceso en el menú de
# aplicaciones y ~/.local/bin/joelive enlazado al binario compilado (así cada
# `cargo build` actualiza la app que abre el icono).
#   scripts/install-linux.sh           # usa target/debug/joelive
#   scripts/install-linux.sh release   # usa target/release/joelive
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
profile=${1:-debug}
bin="$root/target/$profile/joelive"
[ -x "$bin" ] || { echo "Falta $bin: compílalo antes (cargo build${1:+ --release})" >&2; exit 1; }

data=${XDG_DATA_HOME:-$HOME/.local/share}
mkdir -p "$HOME/.local/bin" "$data/applications" "$data/icons/hicolor/scalable/apps"
ln -sf "$bin" "$HOME/.local/bin/joelive"
cp "$root/resources/linux/dev.joedoe.joelive.svg" "$data/icons/hicolor/scalable/apps/"
# Ruta absoluta: el menú no siempre tiene ~/.local/bin en el PATH.
sed "s|^Exec=joelive|Exec=$HOME/.local/bin/joelive|" "$root/resources/linux/dev.joedoe.joelive.desktop" \
  > "$data/applications/dev.joedoe.joelive.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database "$data/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q "$data/icons/hicolor" 2>/dev/null || true
echo "Joelive instalado: búscalo en el menú de aplicaciones o ejecuta «joelive»."
