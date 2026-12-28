#!/bin/bash
# Crea dist/joelive_<versión>_<arch>.deb a partir de target/release/joelive.
#   cargo build --release && scripts/package-deb.sh
# Las bibliotecas que necesita el binario las calcula dpkg-shlibdeps; los
# complementos de GStreamer se cargan al usarse y hay que nombrarlos aquí.
# El paquete sirve para la versión de Ubuntu/Debian donde se compila, y para
# las posteriores.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=target/release/joelive
[ -x "$bin" ] || { echo "Falta $bin: cargo build --release" >&2; exit 1; }
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(dpkg --print-architecture)
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
root=$work/root

install -Dm755 "$bin" "$root/usr/bin/joelive"
install -Dm644 resources/linux/dev.joedoe.joelive.desktop "$root/usr/share/applications/dev.joedoe.joelive.desktop"
install -Dm644 resources/linux/dev.joedoe.joelive.svg "$root/usr/share/icons/hicolor/scalable/apps/dev.joedoe.joelive.svg"
doc=$root/usr/share/doc/joelive
install -Dm644 NOTICE.md "$doc/NOTICE.md"
gzip -9nc THIRD_PARTY_LICENSES.md > "$work/third" && install -Dm644 "$work/third" "$doc/THIRD_PARTY_LICENSES.md.gz"
cat > "$work/copyright" <<COPYRIGHT
Joelive ${version}
Based on Midulive by midudev (https://github.com/midudev/midulive)

Copyright © 2026 Miguel Ángel Durán (midudev)
Copyright © 2026 Joe Doe (Linux port and changes)

GNU General Public License, version 3 only, with the additional terms in
NOTICE.md. The license is in /usr/share/common-licenses/GPL-3.
COPYRIGHT
install -Dm644 "$work/copyright" "$doc/copyright"

# dpkg-shlibdeps pide un debian/control aunque no lo use.
mkdir -p "$work/debian" && printf 'Source: joelive\n\nPackage: joelive\nArchitecture: any\n' > "$work/debian/control"
libs=$(cd "$work" && dpkg-shlibdeps -O "$root/usr/bin/joelive" 2>/dev/null | sed -n 's/^shlibs:Depends=//p')
[ -n "$libs" ] || { echo "dpkg-shlibdeps no devolvió dependencias" >&2; exit 1; }

mkdir -p "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<CONTROL
Package: joelive
Version: $version
Architecture: $arch
Section: video
Priority: optional
Maintainer: Joe Doe <noreply@joedoe.dev>
Homepage: https://stream.joedoe.dev/joelive/
Installed-Size: $(du -k --total --apparent-size "$root/usr" | tail -1 | cut -f1)
Depends: $libs, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-plugins-ugly, gstreamer1.0-pipewire, xdg-desktop-portal, mesa-vulkan-drivers | vulkan-icd, python3-gi, gir1.2-gtk-3.0, gir1.2-webkit2-4.1, pipewire-bin
Recommends: gstreamer1.0-libav, pipewire-pulse, sound-theme-freedesktop
Description: Live streaming and recording app for Linux
 Stream to Twitch, YouTube, Kick or any RTMP server at the same time, and
 record to MP4. Screen, cameras with background removal, video, images, text,
 chat and alerts on one canvas, composed on the GPU.
 .
 Based on Midulive by midudev.
CONTROL
mkdir -p dist
out=dist/joelive_${version}_${arch}.deb
dpkg-deb --root-owner-group -Zxz --build "$root" "$out" >/dev/null
(cd dist && sha256sum "$(basename "$out")" > "$(basename "$out").sha256")
echo "$out · $(du -h "$out" | cut -f1)"
