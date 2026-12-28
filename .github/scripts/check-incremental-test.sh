#!/bin/bash
set -euo pipefail

script="$PWD/.github/scripts/check-incremental.sh"
scratch="$PWD/build/incremental-test-$$-$RANDOM"
mkdir -p build
mkdir -m 700 "$scratch"
trap 'rm -rf -- "$scratch"' EXIT
unset GIT_INDEX_FILE
git -c advice.detachedHead=false clone --quiet --no-hardlinks . "$scratch/checkout"
cd "$scratch/checkout"
printf 'staged\n' > 'added file'
git add 'added file'
printf 'unstaged\n' >> 'added file'
printf '\0binary' >> LICENSE
rm DEVELOPMENT.md
touch untracked
git diff --binary HEAD > ../before.patch

# Inspect the actual input to the first configure, then stop before compiling.
cat > ../configure <<'EOF'
#!/bin/bash
set -eu
[[ $(cat 'added file') == $'staged\nunstaged' ]]
printf '\0binary' | cmp - <(tail -c 7 LICENSE)
[[ ! -e DEVELOPMENT.md && ! -e untracked ]]
exit 42
EOF
chmod +x ../configure
status=0
bash "$script" "$scratch" Debug "$scratch/configure" || status=$?
[[ $status == 42 ]]
git diff --binary HEAD | diff -u ../before.patch -
[[ $(git show ':added file') == staged ]]
