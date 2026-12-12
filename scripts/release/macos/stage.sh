#!/usr/bin/env bash
# Only for clean, disposable GitHub-hosted macOS runners.
set -euo pipefail
[[ "$GITHUB_ACTIONS" == true && "$RUNNER_ENVIRONMENT" == github-hosted && "$RUNNER_OS" == macOS ]]
t="$RUNNER_TEMP"
assets="$GITHUB_WORKSPACE/release-assets"
manifest="$assets/boardproof-$TAG-manifest.json"
case "$(uname -m)" in
  arm64) target=aarch64-apple-darwin; cpu=arm64 ;;
  x86_64) target=x86_64-apple-darwin; cpu=x64 ;;
  *) exit 1 ;;
esac
pcm="$assets/boardproof-kicad-${TAG#v}-$target.zip"
plugin="$HOME/Documents/KiCad/${KVER%.*}/3rdparty/plugins/org_boardproof_native-macos-$cpu"
mkdir -p "$plugin" "$t/project"
unzip -q "$pcm" 'plugins/*' -d "$t/unpacked"
cp -R "$t/unpacked/plugins/." "$plugin/"
export PLUGIN_BINARY="$plugin/boardproof-kicad"
test -x "$PLUGIN_BINARY"
codesign --verify --strict "$PLUGIN_BINARY"
"$PLUGIN_BINARY" --verify-plugin-version "${TAG#v}"

# Exercise the production formula generator against these same pinned archives.
src="$t/homebrew-boardproof"
mkdir -p "$src/Formula"
python scripts/release/homebrew.py "$manifest" "$TAG" --local-assets "$assets" > "$src/Formula/boardproof.rb"
git -C "$src" init -q
git -C "$src" add Formula
git -C "$src" -c user.name=CI -c user.email=ci@example.invalid commit -qm "Local test formula"
brew tap tymm0/boardproof "file://$src"
brew install tymm0/boardproof/boardproof
brew test tymm0/boardproof/boardproof
cli="$(command -v boardproof)"
cmp "$t/verified-cli" "$cli"
codesign --verify --strict "$cli"
brew uninstall --formula tymm0/boardproof/boardproof
brew untap tymm0/boardproof

cp tests/corpus/smoke/plant133/Plant1337.kicad_pcb "$t/project/Plant1337.kicad_pcb"

case "$KVER" in
  9.0.9) sha=75d16b7556c027e948bfe8836b1b419a6925bb6a8391339eabd9b9c8d1737df3 ;;
  10.0.8) sha=501d3e2933a385f1833497469f55326662df7e5d40401239826c40d6fa583f16 ;;
  *) exit 1 ;;
esac
cd "$t"
curl -fsSL --proto '=https' --retry 3 -o kicad.dmg \
  "https://github.com/KiCad/kicad-source-mirror/releases/download/$KVER/kicad-unified-universal-$KVER.dmg"
echo "$sha  kicad.dmg" | shasum -a 256 -c -
hdiutil attach -readonly -nobrowse -mountpoint "$t/volume" kicad.dmg
ditto "$t/volume/KiCad/KiCad.app" "$t/KiCad.app"
hdiutil detach "$t/volume"
app="$t/KiCad.app/Contents"
"$app/MacOS/kicad-cli" version
pcb="$app/Applications/pcbnew.app/Contents/MacOS/pcbnew"
test -x "$pcb"
cfg="$HOME/Library/Preferences/kicad/${KVER%.*}"
mkdir -p "$cfg"
echo '{"api":{"enable_server":true},"graphics":{"canvas_type":2},"do_not_show_again":{"update_check_prompt":true,"data_collection_prompt":true}}' > "$cfg/kicad_common.json"
echo '{"system":{"first_run_shown":true}}' > "$cfg/pcbnew.json"
echo '{"system":{"first_run_shown":true,"check_for_kicad_updates":false}}' > "$cfg/kicad.json"
for table in fp_lib_table sym_lib_table design_block_lib_table; do
  echo "($table (version 7))" > "$cfg/${table//_/-}"
done
"$pcb" "$t/project/Plant1337.kicad_pcb" > "$t/editor.log" 2>&1 </dev/null &
editor=$!
trap 'kill "$editor" 2>/dev/null || true' EXIT
cd "$GITHUB_WORKSPACE"
harness="$t/harness/ipc-acceptance"
chmod 755 "$harness"
codesign --verify --strict "$harness"
# A zero-test filter also exits successfully. Check the test name first.
"$harness" --list | grep -Fx "$1: test"
"$harness" --ignored --exact "$1" --nocapture || {
  tail -40 "$t/editor.log"
  exit 1
}
