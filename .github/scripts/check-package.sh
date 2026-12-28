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
for name in "${executables[@]}"; do
  binary="$contents/MacOS/$name"
  [[ -x "$binary" ]]
  codesign --verify --strict "$binary"
done
