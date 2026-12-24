#!/usr/bin/env bash
# Makes the AppImage from the program that "tauri build --no-bundle" has built. The arguments go to
# "tauri bundle"; the file is in target/release/bundle/appimage/.
#
# Tauri's bundler downloads the tools for it at every build, two of them from releases named
# "continuous", which change without notice. They run on the machine that makes the file, and one
# of them, the runtime, becomes the start of the file that users run. So this script puts tools of
# fixed versions, checked against the sums below, where the bundler looks for its own (a cache
# folder of this run alone), and starts the bundler without a network: it uses these or it fails.
#
# A new version of the Tauri CLI may want other tools (LINUXDEPLOY_COMMIT_HASH and prepare_tools in
# tauri-bundler's linuxdeploy.rs). Then this fails until the list below follows.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# <SHA-256> <path below the cache folder> <address>
fetch() {
    mkdir -p "$(dirname "$work/$2")"
    curl -fsSL --proto '=https' --retry 3 --max-time 300 -o "$work/$2" "$3"
    echo "$1  $work/$2" | sha256sum --check --strict
    chmod +x "$work/$2"
}

github=https://github.com
fetch f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f \
    tauri/AppRun-x86_64 \
    $github/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64
fetch 36a2d7e274d12e1050d0e9ecfe11d339ed54720b2bec464c286d53f8b07f5c62 \
    tauri/linuxdeploy-07333c6-x86_64/linuxdeploy-07333c6-x86_64.AppImage \
    $github/tauri-apps/binary-releases/releases/download/linuxdeploy-07333c6/linuxdeploy-x86_64.AppImage
fetch 992d502a248e14ab185448ddf6f6e7d25558cb84d4623c354c3af350c25fccb3 \
    tauri/linuxdeploy-plugin-appimage-x86_64/linuxdeploy-plugin-appimage.AppImage \
    $github/linuxdeploy/linuxdeploy-plugin-appimage/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-appimage-x86_64.AppImage
fetch 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
    runtime-x86_64 \
    $github/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64

# LDAI_RUNTIME_FILE: linuxdeploy-plugin-appimage downloads the runtime itself without it.
XDG_CACHE_HOME=$work LDAI_RUNTIME_FILE=$work/runtime-x86_64 \
    unshare --map-current-user --net npx --no-install tauri bundle --bundles appimage "$@"
