#!/bin/bash
set -euo pipefail

scratch="$1/incremental-$$-$RANDOM"
profile=$2
cmake=$3
mkdir -m 700 "$scratch"
trap 'rm -rf -- "$scratch"' EXIT

# Include both staged and unstaged edits, but not untracked files or build outputs.
git diff --binary --no-ext-diff --no-textconv HEAD -- > "$scratch/tracked.patch"
unset GIT_INDEX_FILE
git -c advice.detachedHead=false clone --quiet --no-hardlinks . "$scratch/source"
cd "$scratch/source"
if [[ -s ../tracked.patch ]]; then
  git apply --whitespace=nowarn ../tracked.patch
fi
# Keep the revision dirty throughout so BuildInfo cannot mask a missing dependency.
[[ -f CMakeLists.txt && ! -L CMakeLists.txt ]]
printf '\n' >> CMakeLists.txt
"$cmake" -S . -B build "-DCMAKE_BUILD_TYPE=$profile" -DSIGNING_IDENTITY=-
rebuild() {
  "$cmake" --build build --target app
}

cargo="build/cargo/$(printf '%s' "$profile" | tr '[:upper:]' '[:lower:]')"
contents=build/out/tiny-switcher.app/Contents
core=("$cargo/tiny-switcher" "$contents/MacOS/tiny-switcher")
ui=(build/swift/tiny-switcher-ui "$contents/MacOS/tiny-switcher-ui")
guard=("$cargo/tiny-switcher-hotkey-guard" "$contents/MacOS/tiny-switcher-hotkey-guard")

snapshot() {
  # Cargo can replace a hard link without recompiling the binary.
  local files=(
    "${core[@]}" "${ui[@]}" "${guard[@]}"
    build/switcher/app/app.stamp "$contents/_CodeSignature/CodeResources"
  )
  stat -f '%m %N' "${files[@]}"
  shasum -a 256 "${files[@]}"
}

change_source() {
  local source=$1 entry=$2 statement=$3 compiled=$4 packaged=$5
  shift 5
  shasum -a 256 "$@" > build/unaffected.txt
  # Apple's make compares target timestamps at whole-second precision.
  sleep 1
  # Inject an observable operation at the entry point, independent of diagnostics.
  if ! awk -v entry="$entry" -v statement="$statement" '
      { print }
      index($0, entry) { print statement; matches++ }
      END { exit matches != 1 }
    ' "$source" > build/mutated; then
    echo "Expected exactly one entry point in $source" >&2
    exit 1
  fi
  mv build/mutated "$source"
  rebuild
  for binary in "$compiled" "$packaged"; do
    if ! LC_ALL=C grep -aFq "$marker" "$binary"; then
      echo "Changing $source did not update $binary" >&2
      exit 1
    fi
  done
  shasum -a 256 -c build/unaffected.txt
}

rebuild
marker="tiny-switcher-incremental-$$-$RANDOM"
change_source switcher/src/tiny-switcher.rs 'fn main() {' "eprintln!(\"$marker\");" \
  "${core[@]}" "${ui[@]}" "${guard[@]}"
# The app signature in the packaged core seals the new UI helper.
change_source switcher/ui/Main.swift 'static func main() {' "print(\"$marker\")" \
  "${ui[@]}" "${core[0]}" "${guard[@]}"
snapshot > build/before.txt
sleep 1
rebuild
snapshot | diff -u build/before.txt -
