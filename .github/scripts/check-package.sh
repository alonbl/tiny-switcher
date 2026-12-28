#!/bin/bash
set -euo pipefail

cd "${1:-build}"
{
  IFS= read -r output
  IFS= read -r version
  IFS= read -r build
  IFS= read -r architecture
  IFS= read -r minimum
} < package.config
archive="$output/tiny-switcher-$version-$build-$architecture.zip"
if [[ ! -f "$archive" || -L "$archive" || ! -s "$archive" ]]; then
  echo "Expected a nonempty package: $archive" >&2
  exit 1
fi

destination="$PWD/verified-package-$$-$RANDOM"
mkdir -m 700 "$destination"
trap 'rm -rf -- "$destination"' EXIT
ditto -x -k "$archive" "$destination/extracted"
cd "$destination/extracted"
bundle=tiny-switcher.app
contents="$bundle/Contents"
executables=(tiny-switcher tiny-switcher-hotkey-guard tiny-switcher-ui)
expected=(
  "$bundle" "$contents" "$contents/Info.plist"
  "$contents/_CodeSignature" "$contents/_CodeSignature/CodeResources"
  "$contents/Resources" "$contents/Resources/tiny-switcher.icns"
  "$contents/MacOS"
)
for name in "${executables[@]}"; do
  expected+=("$contents/MacOS/$name")
done
printf '%s\n' "${expected[@]}" | sort > ../expected-package.txt
find . -mindepth 1 -print | sed 's|^\./||' | sort | diff -u ../expected-package.txt -
[[ -z "$(find . -type l -print)" ]]
diff -r "$output/$bundle" "$bundle"
codesign --verify --deep --strict "$bundle"
check_plist() {
  local actual
  actual=$(plutil -extract "$1" raw "$contents/Info.plist")
  if [[ "$actual" != "$2" ]]; then
    echo "Expected $1=$2, found $actual" >&2
    exit 1
  fi
}
check_plist CFBundleShortVersionString "$version"
check_plist CFBundleVersion "$build"
check_plist LSMinimumSystemVersion "$minimum"
for name in "${executables[@]}"; do
  binary="$contents/MacOS/$name"
  [[ -x "$binary" ]]
  codesign --verify --strict "$binary"
  arch=$(xcrun lipo -archs "$binary")
  deployment=$(xcrun vtool -show-build "$binary" | awk '$1 == "platform" || $1 == "minos" {print $2}')
  if [[ "$arch" != "$architecture" || "$deployment" != "MACOS"$'\n'"$minimum" ]]; then
    echo "::error::$name must target $architecture macOS $minimum; found $arch $deployment"
    exit 1
  fi
done
if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
  printf 'archive=%s\n' "$archive" >> "$GITHUB_OUTPUT"
fi
