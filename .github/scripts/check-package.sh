#!/bin/bash
set -euo pipefail

archives=(build/out/tiny-switcher-*.zip)
[[ ${#archives[@]} == 1 && -s "${archives[0]}" ]]
destination=build/verified-package
mkdir "$destination"
ditto -x -k "${archives[0]}" "$destination"

cd "$destination"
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
diff -r "../out/$bundle" "$bundle"
codesign --verify --deep --strict "$bundle"
minimum=$(plutil -extract LSMinimumSystemVersion raw "$contents/Info.plist")
[[ "$minimum" == 14.0 ]]
for name in "${executables[@]}"; do
  binary="$contents/MacOS/$name"
  [[ -x "$binary" ]]
  codesign --verify --strict "$binary"
  arch=$(xcrun lipo -archs "$binary")
  deployment=$(xcrun vtool -show-build "$binary" | awk '$1 == "platform" || $1 == "minos" {print $2}')
  if [[ "$arch" != arm64 || "$deployment" != "MACOS"$'\n'"$minimum" ]]; then
    echo "::error::$name must target arm64 macOS $minimum; found $arch $deployment"
    exit 1
  fi
done
