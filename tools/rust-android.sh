#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
sdk="${ANDROID_SDK_ROOT:-${ANDROID_HOME:?Set ANDROID_SDK_ROOT or ANDROID_HOME}}"
ndk="${ANDROID_NDK_HOME:-$sdk/ndk/27.2.12479018}"
bin="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"

if [[ $# -eq 0 ]]; then
    set -- arm64-v8a x86_64
fi

for abi in "$@"; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android ;;
        x86_64) target=x86_64-linux-android ;;
        *) echo "Unsupported Android ABI: $abi" >&2; exit 1 ;;
    esac
    linker="$bin/${target}26-clang"
    [[ -x "$linker" ]] || { echo "Android NDK linker not found: $linker" >&2; exit 1; }
    rustup target add "$target"
    RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384" cargo --config "target.$target.linker='$linker'" build --release --locked \
        -p web-server-android-runner --target "$target"
    install -D -m 755 "target/$target/release/web-server-android-runner" \
        "app/src/main/jniLibs/$abi/libwebserver_runner.so"
done
