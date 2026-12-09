#!/bin/sh
# Exercise the actual Make recipes with stand-ins for Cargo and the Rust packager.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
mkdir "$tmp/checkout with spaces"
cd "$tmp/checkout with spaces"
cp "$root/Makefile" .
cat >> Makefile <<'MAKE'
.PHONY: fixture-components fixture-binaries
fixture-components:
	@echo $(COMPONENTS)
fixture-binaries:
	@echo $(BINARIES)
MAKE

export CARGO_TARGET_DIR="$tmp/build cache" BUILD_LOG="$tmp/build-args"
components=$(make -s fixture-components)
names=$(make -s fixture-binaries)
# Visits need the helper beside the real CLI, both in the bundle and at install.
printf '%s\n' $names | grep -qx mrc-switch
printf '%s\n' $names | grep -qx mrc-tool-terminal
printf '%s\n' $components | grep -qx bubblepicker
printf '%s\n' $names | grep -qx mrc-bubblepicker
for component in $components; do mkdir -p "components/$component"; done
mkdir "$tmp/fake-bin"
cat > "$tmp/fake-bin/cargo" <<'CARGO'
#!/bin/sh
printf '%s:%s\n' "${PWD##*/}" "$*" >> "$BUILD_LOG"
[ "${FAIL_COMPONENT:-}" != "${PWD##*/}" ]
CARGO
cat > "$tmp/fake-bin/pack" <<'PACK'
#!/bin/sh
set -eu
bin=$1
out=$2
shift 2
[ "${FAIL_PACK:-0}" = 0 ] || exit 19
for name do
  test -x "$bin/$name"
  test "$name" != mrc-witch
  cat "$bin/$name"
done > "$out"
chmod 0755 "$out"
PACK
chmod +x "$tmp/fake-bin/cargo" "$tmp/fake-bin/pack"
# Exercise both default prefixes without writing to host binary directories.
cat > "$tmp/fake-bin/id" <<'IDENTITY'
#!/bin/sh
test "$#" -eq 1 && test "$1" = -u
echo "${TEST_INSTALL_UID:-1000}"
IDENTITY
chmod +x "$tmp/fake-bin/id"
export PATH="$tmp/fake-bin:$PATH"
for profile in release debug; do
  cache="$CARGO_TARGET_DIR/$profile"
  mkdir -p "$cache"
  cp "$tmp/fake-bin/pack" "$cache/wizard-pack"
  for name in $names mrc-wizard bound-tool; do
    printf '%s/%s\n' "$profile" "$name" > "$cache/$name"
    chmod 0755 "$cache/$name"
  done
done

if make -s install DESTDIR="$tmp/stage" 2>"$tmp/error"; then exit 1; fi
grep -q 'Missing executable' "$tmp/error"
test ! -e "$tmp/stage"
make -s >"$tmp/build-output"
grep -Fq '==> Staging executables in build/release/bin' "$tmp/build-output"
grep -Fq '==> Packing mrc-witch from ' "$tmp/build-output"
grep -Fq '==> Build complete: ' "$tmp/build-output"
# The completion line is the final output; no executable inventory follows it.
awk '/==> Build complete:/ { summary=1; next } summary && NF { exit 1 }' \
  "$tmp/build-output"
set -- $components
test "$(wc -l < "$BUILD_LOG")" -eq "$#"
grep -qx 'wizard:build --locked --release' "$BUILD_LOG"
grep -qx 'reporting:build --locked --release' "$BUILD_LOG"
grep -qx 'bubblepicker:build --locked --release' "$BUILD_LOG"
test -x build/release/bin/mrc-witch
test ! -L build/release/bin/mrc-witch
cmp build/release/bin/mrc-wizard "$CARGO_TARGET_DIR/release/mrc-wizard"
cp build/release/bin/mrc-witch "$tmp/release-bundle"
: > "$BUILD_LOG"
make -s wizard-bundle PROFILE=debug ALL=1 >/dev/null
test "$(wc -l < "$BUILD_LOG")" -eq "$#"
grep -qx 'gateway:build --locked' "$BUILD_LOG"
cp build/debug/bin/mrc-witch "$tmp/debug-bundle"
if cmp -s "$tmp/release-bundle" "$tmp/debug-bundle"; then exit 1; fi

: > "$BUILD_LOG"
if FAIL_COMPONENT=auth make -s >/dev/null 2>&1; then exit 1; fi
if grep -q '^state:' "$BUILD_LOG"; then exit 1; fi
if FAIL_PACK=1 make -s >"$tmp/failed-build-output" 2>&1; then exit 1; fi
if grep -q '==> Build complete:' "$tmp/failed-build-output"; then exit 1; fi
if make -s install-witch DESTDIR="$tmp/failed-stage" 2>"$tmp/error"; then exit 1; fi
grep -q 'Missing executable: .*mrc-witch' "$tmp/error"
test ! -e "$tmp/failed-stage"
cmp "$tmp/debug-bundle" build/debug/bin/mrc-witch
make -s >/dev/null
if make -s PROFILE=invalid >/dev/null 2>&1; then exit 1; fi
if make -s ALL=invalid >/dev/null 2>&1; then exit 1; fi

# Simulate an installer with a different HOME and no access to the build cache.
mv "$CARGO_TARGET_DIR" "$tmp/unused-cache"
unset CARGO_TARGET_DIR
export HOME="$tmp/installer-home" XDG_CACHE_HOME="$tmp/installer-cache"
: > "$BUILD_LOG"
for profile in release debug; do
  stage="$tmp/$profile stage"
  if [ "$profile" = release ]; then
    make -s install DESTDIR="$stage" >"$tmp/install-output"
    bin="$stage$HOME/.local/bin"
  else
    make -s install DESTDIR="$stage" PREFIX=/usr PROFILE=debug >"$tmp/install-output"
    bin="$stage/usr/bin"
  fi
  cmp "$tmp/$profile-bundle" "$bin/mrc-witch"
  set -- $names mrc-witch mrc-wizard mrc-bound-tool
  total=$#
  grep -Fq "==> Checking $total executables from build/$profile/bin" "$tmp/install-output"
  grep -Fq "==> Staging $total executables for installation in $bin" "$tmp/install-output"
  test "$(grep -c '] Installed ' "$tmp/install-output")" -eq "$total"
  i=0
  for name in $names mrc-wizard mrc-bound-tool mrc-witch; do
    i=$((i + 1))
    grep -Fxq "  [$i/$total] Installed $bin/$name" "$tmp/install-output"
  done
  test "$(find "$stage" -type f | wc -l)" -eq "$#"
  for name in "$@"; do test "$(stat -c %a "$bin/$name")" = 755; done
  for name in $names; do
    cmp "$tmp/unused-cache/$profile/$name" "$bin/$name"
  done
  cmp "$tmp/$profile-bundle" "$bin/mrc-witch"
done
make -s install PREFIX="$tmp/personal prefix" 2>"$tmp/path-notice"
grep -Fq "Notice: $tmp/personal prefix/bin is not in the current PATH." "$tmp/path-notice"
PATH="$tmp/personal prefix/bin:$PATH" make -s install PREFIX="$tmp/personal prefix" >/dev/null 2>"$tmp/path-notice"
test ! -s "$tmp/path-notice"
# A substring match is not a PATH entry, and DESTDIR is not a runtime prefix.
PATH="$tmp/personal prefix/bin-other:$PATH" make -s install PREFIX="$tmp/personal prefix" >/dev/null 2>"$tmp/path-notice"
grep -Fq "Notice: $tmp/personal prefix/bin is not in the current PATH." "$tmp/path-notice"
make -s install DESTDIR="$tmp/path-stage" BINDIR=/usr/bin >/dev/null 2>"$tmp/path-notice"
test ! -s "$tmp/path-notice"
cmp "$tmp/release-bundle" "$tmp/personal prefix/bin/mrc-witch"
cmp "$tmp/unused-cache/release/mrc-switch" "$tmp/personal prefix/bin/mrc-switch"
for tool in mrc-tool-inform mrc-tool-tmux mrc-run-scratch mrc-goal-scratch mrc-tool-compare; do
    grep -qx "release/$tool" "$tmp/release-bundle"
done
grep -qx release/mrc-switch "$tmp/release-bundle"
grep -qx release/mrc-bubblepicker "$tmp/release-bundle"
cmp "$tmp/unused-cache/release/mrc-bubblepicker" "$tmp/personal prefix/bin/mrc-bubblepicker"
bin="$tmp/custom bindir"
mkdir -p "$bin" "$tmp/occupied"
ln -s "$tmp/occupied" "$bin/mrc-witch"
printf 'old client\n' > "$bin/mrc-cli"
if make -s install-witch BINDIR="$bin" 2>"$tmp/error"; then exit 1; fi
grep -Fq "Binary destination is a directory: $bin/mrc-witch" "$tmp/error"
test "$(cat "$bin/mrc-cli")" = "old client"
test ! -e "$bin/mrcd"
test ! -s "$BUILD_LOG"
test ! -e "$HOME" && test ! -e "$XDG_CACHE_HOME"
TEST_INSTALL_UID=0 make -s install DESTDIR="$tmp/system stage"
test -x "$tmp/system stage/usr/local/bin/mrc-wizard"
test -x "$tmp/system stage/usr/local/bin/mrc-witch"
TEST_INSTALL_UID=0 make -s uninstall DESTDIR="$tmp/system stage"
test -x "$tmp/system stage/usr/local/bin/mrc-witch"
test ! -e "$tmp/system stage/usr/local/bin/mrc-wizard"
test ! -e "$tmp/system stage/usr/local/bin/mrc-bubblepicker"
make -s install-witch
test "$(find "$HOME/.local/bin" -type f | wc -l)" -eq 1
mkdir -p "$HOME/.config/mrc" "$HOME/.local/share/mrc-witch/sessions"
touch "$HOME/.config/mrc/keep" "$HOME/.local/share/mrc-witch/sessions/keep"
make -s install
touch "$HOME/.local/bin/unrelated"
make -s uninstall
test -x "$HOME/.local/bin/mrc-witch" && test ! -e "$HOME/.local/bin/mrc-wizard"
make -s install
make -s uninstall-witch
test ! -e "$HOME/.local/bin/mrc-witch" && test -x "$HOME/.local/bin/mrc-wizard"
make -s uninstall uninstall-witch
test -f "$HOME/.local/bin/unrelated" && test -f "$HOME/.config/mrc/keep"
test -f "$HOME/.local/share/mrc-witch/sessions/keep"
printf 'Make build, split installation and uninstall checks passed.\n'
