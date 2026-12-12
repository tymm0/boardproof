#!/usr/bin/env bash
# Only for clean, disposable GitHub-hosted macOS runners.
set -euo pipefail
[[ "$GITHUB_ACTIONS" == true && "$RUNNER_ENVIRONMENT" == github-hosted && "$RUNNER_OS" == macOS ]]
t="$RUNNER_TEMP"
assets="$GITHUB_WORKSPACE/release-assets"
manifest="$assets/boardproof-$TAG-manifest.json"
pcm="$assets/org.boardproof.kicad-ipc-${TAG#v}.zip"
plugin="$HOME/Documents/KiCad/${KVER%.*}/3rdparty/plugins/org_boardproof_kicad-ipc"

# Validate and stage the assembled ZIP, without regenerating its embedded pins.
PYTHONPATH=scripts/release python - "$pcm" "$assets/pcm-submission-metadata.json" <<'PY'
from pathlib import Path
import sys
from package_pcm import validate_pcm_zip
print(validate_pcm_zip(Path(sys.argv[1]), require_official_schemas=True,
                       submission_metadata_path=Path(sys.argv[2])))
PY
mkdir -p "$plugin" "$t/project"
unzip -q "$pcm" 'plugins/*' -d "$t/unpacked"
cp -R "$t/unpacked/plugins/." "$plugin/"
cmp "$manifest" "$plugin/release_manifest.json"
echo "PLUGIN=$plugin" >> "$GITHUB_ENV"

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
PLUGIN="$plugin" python scripts/release/macos/smoke.py brew
brew uninstall --formula tymm0/boardproof/boardproof
brew untap tymm0/boardproof

# This short-lived test root is used only by the loopback server and client.
"$(brew --prefix openssl@3)/bin/openssl" req -x509 -newkey rsa:2048 -nodes -keyout "$t/key" \
  -out "$t/cert" -days 1 -subj /CN=localhost -addext subjectAltName=DNS:localhost 2>/dev/null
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
vpy="$HOME/Library/Caches/kicad/${KVER%.*}/python-environments/org.boardproof.kicad-ipc/bin/python"
for i in {1..40}; do
  if kill -0 "$editor" && test -x "$vpy" && "$vpy" -c "import kipy, certifi, wx" 2>/dev/null; then
    echo "VPY=$vpy" >> "$GITHUB_ENV"
    exit 0
  fi
  sleep 3
done
tail -40 "$t/editor.log"
exit 1
