#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
release=https://github.com/sudiptacmd/homedroid/releases/download/v1.2.2
work=$(mktemp -d)
trap 'sudo rm -rf "$work"' EXIT
cd "$work"
curl -fsSL --retry 2 "$release/SHA256SUMS" -o SHA256SUMS
if (($# == 0)); then set -- arm64-v8a x86_64; fi
for abi in "$@"; do
    case "$abi" in arm64-v8a|x86_64) ;; *) echo "Unknown ABI: $abi" >&2; exit 2 ;; esac
    platform=linux/amd64
    [[ $abi != arm64-v8a ]] || platform=linux/arm64
    apk=homedroid-1.2.2-$abi.apk
    curl -fsSL --retry 2 "$release/$apk" -o "$apk"
    grep -F "  $apk" SHA256SUMS | sha256sum -c -
    libdir="$root/app/src/main/jniLibs/$abi"
    mkdir -p "$libdir"
    for lib in libproot.so libproot-loader.so; do
        unzip -p "$apk" "lib/$abi/$lib" > "$libdir/$lib"
        test -s "$libdir/$lib"
    done
    container=$(docker create --platform "$platform" alpine:3.24 sh -ec '
        apk add --no-cache php84 php84-session php84-ctype php84-curl php84-dom php84-exif \
            php84-fileinfo php84-gd php84-iconv php84-mbstring php84-openssl php84-xml php84-zip
        mkdir -p /site /tmp/sessions
    ')
    trap 'docker rm -f "$container" >/dev/null 2>&1 || true; sudo rm -rf "$work"' EXIT
    docker start -a "$container"
    [[ $(docker inspect --format='{{.State.ExitCode}}' "$container") = 0 ]]
    docker export "$container" | gzip -n > "$root/app/src/main/assets/runtime-$abi.rootfs"
    docker rm "$container" >/dev/null
    trap 'sudo rm -rf "$work"' EXIT
done
