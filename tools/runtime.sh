#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
release=https://github.com/sudiptacmd/homedroid/releases/download/v1.2.2
work=$(mktemp -d)
trap 'sudo rm -rf "$work"' EXIT
cd "$work"
python3 "$root/tools/delta.py" --self-test
python3 "$root/tools/canonical_rootfs.py" --self-test
python3 "$root/tools/reuse_runtime.py" --self-test
curl -fsSL --retry 2 "$release/SHA256SUMS" -o SHA256SUMS
curl -fsSL --retry 2 https://curl.se/ca/cacert.pem -o "$root/app/src/main/assets/ftp-ca.pem"
if (($# == 0)); then set -- arm64-v8a x86_64; fi
for abi in "$@"; do
    case "$abi" in arm64-v8a|x86_64) ;; *) echo "Unknown ABI: $abi" >&2; exit 2 ;; esac
    platform=linux/amd64
    cfarch=amd64
    cfdigest=55a73f40dfac9bee4a3bde83d8e8ff9364ba35816c4921adca949dc4fb9ba3ef
    if [[ $abi == arm64-v8a ]]; then
        platform=linux/arm64
        cfarch=arm64
        cfdigest=113022beb797eb4bb1fa4a32f451aac7ea013dbfad1a55ee22b59c424bf2d373
    fi
    # Official pinned Linux binary, not an unverified third-party Android APK.
    curl -fsSL --retry 2 "https://github.com/cloudflare/cloudflared/releases/download/2026.12.0/cloudflared-linux-$cfarch" -o "cloudflared-$abi"
    printf '%s  %s\n' "$cfdigest" "cloudflared-$abi" | sha256sum -c -
    cp "cloudflared-$abi" "$root/app/src/main/assets/cloudflared-$abi.bin"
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
        apk add --no-cache php84 php84-opcache php84-session php84-ctype php84-curl php84-dom php84-exif \
            php84-fileinfo php84-gd php84-iconv php84-mbstring php84-openssl php84-xml php84-zip \
            php84-fpm php84-pdo php84-pdo_sqlite php84-sqlite3 php84-mysqli php84-pdo_mysql php84-mysqlnd
        # Rust motoru PHP sayfalarını PRoot içindeki php-fpm84 ile çalıştırır.
        test -x /usr/sbin/php-fpm84
        test -f /usr/lib/php84/modules/opcache.so
        php84 -m | grep -qi "^Zend OPcache$"
        # P4: SQLite (dosya tabanlı) ve harici MySQL/MariaDB bağlantısı için istemci sürücüleri; sunucu (daemon) yok.
        for ext in PDO pdo_sqlite sqlite3 mysqli pdo_mysql; do php84 -m | grep -qix "$ext"; done
        php84 -r "exit((new PDO(\"sqlite::memory:\"))->query(\"select 1\")->fetchColumn() == 1 ? 0 : 1);"
        mkdir -p /site /tmp/sessions
    ')
    trap 'docker rm -f "$container" >/dev/null 2>&1 || true; sudo rm -rf "$work"' EXIT
    docker start -a "$container"
    [[ $(docker inspect --format='{{.State.ExitCode}}' "$container") = 0 ]]
    docker export "$container" > "$work/rootfs-$abi.tar"
    python3 "$root/tools/canonical_rootfs.py" "$work/rootfs-$abi.tar" "$root/app/src/main/assets/runtime-$abi.rootfs"
    rm "$work/rootfs-$abi.tar"
    docker rm "$container" >/dev/null
    trap 'sudo rm -rf "$work"' EXIT
done
