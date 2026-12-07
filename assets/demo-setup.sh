#!/usr/bin/env bash
# Builds the fake projects shown in assets/demo.gif, under /tmp/lazyprune-demo.
# macOS only: sizes come from APFS clones (cp -c) of one file, so the
# directories show realistic sizes while using almost no disk.
set -euo pipefail

DEMO=/tmp/lazyprune-demo
rm -rf "$DEMO"
mkdir -p "$DEMO"
BASE="$DEMO/.base"
dd if=/dev/zero of="$BASE" bs=1m count=64 2>/dev/null # 64 MB, cloned below

# Names given to the clones, so that the tree preview looks real
NAMES=(index.js lib.js core.js utils.js cli.js bundle.js worker.js types.d.ts
  runtime.js server.js client.js shared.js vendor.js main.js app.js data.bin
  cache.db assets.pak symbols.dat chunk.wasm)

# fill DIR SIZE_MB SUBDIR...: spread SIZE_MB over the subdirs, as 64 MB clones
fill() {
  local dir=$1 size=$2
  shift 2
  local clones=$(((size + 63) / 64)) i=0
  for sub in "$@"; do mkdir -p "$dir/$sub"; done
  while [ "$i" -lt "$clones" ]; do
    local sub=${*:$((i % $# + 1)):1}
    cp -c "$BASE" "$dir/$sub/${NAMES[$((i / $#))]}"
    i=$((i + 1))
  done
}

# project NAME INDICATOR...: a git repo holding the given indicator files
project() {
  local dir="$DEMO/Develop/$1"
  shift
  mkdir -p "$dir"
  git -C "$dir" init -q
  for file in "$@"; do
    mkdir -p "$(dirname "$dir/$file")"
    echo '{}' >"$dir/$file"
  done
}

# age PATH DAYS: last modified DAYS ago
age() { touch -t "$(date -v-"$2"d +%Y%m%d%H%M)" "$1"; }

D=$DEMO/Develop
project webapp package.json next.config.mjs
fill "$D/webapp/node_modules" 1800 react react-dom next typescript @babel/core webpack
fill "$D/webapp/.next" 450 cache server static
age "$D/webapp/node_modules" 2
age "$D/webapp/.next" 1

project api-server package.json
fill "$D/api-server/node_modules" 900 express prisma typescript @types/node
fill "$D/api-server/dist" 70 routes
age "$D/api-server/node_modules" 14
age "$D/api-server/dist" 3

project mobile-app package.json ios/Podfile android/app/build.gradle
fill "$D/mobile-app/node_modules" 1200 react-native metro @babel/core
fill "$D/mobile-app/ios/Pods" 1100 React-Core hermes-engine Yoga
fill "$D/mobile-app/android/app/build" 600 intermediates outputs
age "$D/mobile-app/node_modules" 5
age "$D/mobile-app/ios/Pods" 40
age "$D/mobile-app/android/app/build" 21

project rust-cli Cargo.toml
fill "$D/rust-cli/target" 2400 debug release
age "$D/rust-cli/target" 7

project ml-pipeline pyproject.toml
fill "$D/ml-pipeline/.venv" 750 lib bin
fill "$D/ml-pipeline/.mypy_cache" 40 3.12
age "$D/ml-pipeline/.venv" 90
age "$D/ml-pipeline/.mypy_cache" 60

project flutter-app pubspec.yaml
fill "$D/flutter-app/build" 1300 app ios
fill "$D/flutter-app/.dart_tool" 220 flutter_build
age "$D/flutter-app/build" 120
age "$D/flutter-app/.dart_tool" 120

# Small enough to be hidden by the default 10 MB minimum (`a` shows it)
project blog package.json
mkdir -p "$D/blog/node_modules/marked"
echo '{}' >"$D/blog/node_modules/marked/package.json"

rm "$BASE"
echo "Demo projects ready in $D"
