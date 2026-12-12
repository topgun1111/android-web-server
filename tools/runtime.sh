#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
release=https://github.com/sudiptacmd/homedroid/releases/download/v1.2.2
work=$(mktemp -d)
trap 'sudo rm -rf "$work"' EXIT
cd "$work"
curl -fsSL --retry 2 "$release/SHA256SUMS" -o SHA256SUMS
for abi in arm64-v8a x86_64; do
    arch=$abi
    [[ $abi != arm64-v8a ]] || arch=aarch64
    apk=homedroid-1.2.2-$abi.apk
    curl -fsSL --retry 2 "$release/$apk" -o "$apk"
    grep -F "  $apk" SHA256SUMS | sha256sum -c -
    libdir="$root/app/src/main/jniLibs/$abi"
    mkdir -p "$libdir"
    for lib in libproot.so libproot-loader.so; do
        unzip -p "$apk" "lib/$abi/$lib" > "$libdir/$lib"
        test -s "$libdir/$lib"
    done
    mkdir -p "${arch}-root"
    docker run --rm -v "$work/${arch}-root:/out" alpine:3.24 sh -ec '
        mkdir -p /out/etc/apk/keys
        cp -L /etc/apk/keys/* /out/etc/apk/keys/
        apk --root /out --arch "$1" --initdb --no-cache --no-scripts             --repository https://dl-cdn.alpinelinux.org/alpine/v3.24/main             --repository https://dl-cdn.alpinelinux.org/alpine/v3.24/community             add alpine-baselayout busybox php84 php84-session php84-ctype php84-curl php84-dom             php84-exif php84-fileinfo php84-gd php84-iconv php84-mbstring php84-openssl php84-xml php84-zip
        mkdir -p /out/dev /out/proc /out/sys /out/tmp /out/site
    ' sh "$arch"
    sudo tar --numeric-owner -C "${arch}-root" -czf "$root/app/src/main/assets/runtime-$abi.tar.gz" .
done
