#!/bin/sh
# Publica una versión nueva de Midulive desde este Mac. La firma y la notarización
# se hacen aquí: el certificado y la clave de notarización no salen del llavero.
#
#   ./scripts/release.sh 0.2.0      compila, firma, notariza y publica la versión 0.2.0
#   ./scripts/release.sh --dry-run  sólo compila y empaqueta la versión actual en dist/
#
# Hace el commit «chore(release): v0.2.0», empaqueta la app con scripts/package.sh,
# sube el commit con la etiqueta v0.2.0 y crea la release de GitHub con los zips de Apple
# Silicon e Intel, sus SHA-256 y las notas de los commits desde la versión anterior. Por último apunta el
# cask de Homebrew (midudev/homebrew-tap) a la versión nueva. Si algo falla antes de
# subir nada, deshace el commit.
#
# Necesita el certificado «Developer ID Application» en el llavero, credenciales de
# notarytool en el perfil MIDULIVE_NOTARY_PROFILE (por defecto «midulive»; ver
# docs/DEVELOPMENT.md) y `gh` con la sesión iniciada y permiso de escritura en el tap.
set -eu
cd "$(dirname "$0")/.."

die() { echo "Error: $*" >&2; exit 1; }

case ${1:-} in
--dry-run) exec ./scripts/package.sh ;;
"" | -*) die "uso: ./scripts/release.sh X.Y.Z  o  ./scripts/release.sh --dry-run" ;;
esac
VERSION=$1
echo "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$' || die "versión no válida: $VERSION"
TAG="v$VERSION"
TAP_REPO=midudev/homebrew-tap
export MIDULIVE_NOTARY_PROFILE="${MIDULIVE_NOTARY_PROFILE:-midulive}"

[ -z "$(git status --porcelain)" ] || die "hay cambios sin commit"
[ "$(git rev-parse --abbrev-ref HEAD)" = main ] || die "las releases salen de main"
git fetch --quiet --tags origin main
git merge-base --is-ancestor origin/main HEAD || die "main va por detrás de origin/main"
git rev-parse -q --verify "refs/tags/$TAG" >/dev/null && die "la versión $TAG ya está publicada"
gh auth status >/dev/null 2>&1 || die "gh no tiene la sesión iniciada (gh auth login)"
[ "$(gh api "repos/$TAP_REPO" --jq .permissions.push 2>/dev/null)" = true ] ||
	die "gh no puede escribir en $TAP_REPO (el tap de Homebrew)"
security find-identity -v -p codesigning | grep -q '"Developer ID Application' ||
	die "falta el certificado «Developer ID Application» en el llavero"
xcrun notarytool history --keychain-profile "$MIDULIVE_NOTARY_PROFILE" >/dev/null 2>&1 ||
	die "notarytool no tiene credenciales válidas en el perfil «$MIDULIVE_NOTARY_PROFILE»"

CURRENT=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [ "$VERSION" != "$CURRENT" ]; then
	sed -i '' "1,/^version = /s/^version = \".*\"/version = \"$VERSION\"/" Cargo.toml
	cargo update --workspace --quiet
	git add Cargo.toml Cargo.lock
	git commit --quiet -m "chore(release): $TAG"
else
	# La versión ya está en Cargo.toml (la primera, o una que se subió a mano).
	git commit --quiet --allow-empty -m "chore(release): $TAG"
fi
RELEASE=$(git rev-parse HEAD)

# Hasta que el commit está subido, un fallo (o Ctrl-C) lo deshace: --keep devuelve
# Cargo.toml y Cargo.lock a la versión anterior y no toca otros cambios.
undo() {
	git tag -d "$TAG" >/dev/null 2>&1 || true
	if [ "$(git rev-parse HEAD)" = "$RELEASE" ] && git reset --quiet --keep HEAD~1; then
		echo "Se ha deshecho el commit de release; no se ha subido nada." >&2
	else
		echo "Deshaz el commit de release a mano: git reset --keep $RELEASE~1" >&2
	fi
}
trap 'status=$?; [ "$status" = 0 ] || undo' EXIT
trap 'exit 130' INT TERM

./scripts/package.sh
for app in dist/Midulive.app dist/x86_64/Midulive.app; do
	xcrun stapler validate "$app" >/dev/null || die "$app no ha salido notarizada"
done

ARM="dist/Midulive-$VERSION-macos-arm64.zip"
INTEL="dist/Midulive-$VERSION-macos-x86_64.zip"
NOTES=dist/release-notes.md
git tag "$TAG"
git push --quiet --atomic origin main "refs/tags/$TAG"
trap - EXIT INT TERM

gh release create "$TAG" "$ARM" "$ARM.sha256" "$INTEL" "$INTEL.sha256" --verify-tag --title "Midulive $VERSION" --notes-file "$NOTES" ||
	die "$TAG ya está subida, pero la release no se ha creado. Reinténtalo con:
  gh release create $TAG $ARM $ARM.sha256 $INTEL $INTEL.sha256 --verify-tag --title 'Midulive $VERSION' --notes-file $NOTES"

# El cask de Homebrew (brew install --cask midudev/tap/midulive) sale de
# scripts/midulive.rb con la versión nueva y las sumas de los zips que se acaban de subir.
ARM_SHA256=$(cut -d' ' -f1 "$ARM.sha256")
INTEL_SHA256=$(cut -d' ' -f1 "$INTEL.sha256")
CASK=dist/midulive.rb
sed -e "s/@VERSION@/$VERSION/" -e "s/@ARM_SHA256@/$ARM_SHA256/" -e "s/@INTEL_SHA256@/$INTEL_SHA256/" scripts/midulive.rb >"$CASK"
update_tap() {
	tap=$(mktemp -d) &&
		gh repo clone "$TAP_REPO" "$tap" -- --quiet --depth 1 &&
		cp "$CASK" "$tap/Casks/midulive.rb" &&
		git -C "$tap" commit --quiet -am "midulive $VERSION" &&
		git -C "$tap" push --quiet &&
		rm -rf "$tap"
}
update_tap || die "la release $TAG está publicada, pero el cask de Homebrew no se ha actualizado.
Copia $CASK a Casks/midulive.rb de $TAP_REPO"
echo "Publicada $TAG; el cask de Homebrew ya apunta a ella."
