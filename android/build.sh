#!/bin/sh
set -eu

DIR="$(cd "$(dirname "$0")" && pwd)"

find_ndk_clang() {
    if [ -n "${NDK_CLANG:-}" ] && [ -x "$NDK_CLANG" ]; then
        echo "$NDK_CLANG"
        return 0
    fi
    ndk="${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}"
    if [ -n "$ndk" ]; then
        for host in darwin-x86_64 darwin-arm64 linux-x86_64; do
            cand="$ndk/toolchains/llvm/prebuilt/$host/bin/aarch64-linux-android28-clang"
            if [ -x "$cand" ]; then
                echo "$cand"
                return 0
            fi
        done
    fi
    if command -v aarch64-linux-android28-clang >/dev/null 2>&1; then
        command -v aarch64-linux-android28-clang
        return 0
    fi
    return 1
}

NDK_CLANG="$(find_ndk_clang || true)"
if [ -z "$NDK_CLANG" ] || [ ! -x "$NDK_CLANG" ]; then
    echo "Android NDK clang not found. Set NDK_CLANG or ANDROID_NDK_HOME / ANDROID_NDK_ROOT." >&2
    exit 1
fi

"$NDK_CLANG" -O2 -Wall -Wextra -Wl,-z,max-page-size=4096 \
    -o "$DIR/vqe-bridge-arm64" "$DIR/vqe_bridge.c"

"$NDK_CLANG" -O2 -Wall -Wextra -Wl,-z,max-page-size=4096 \
    -o "$DIR/aaudio-sink-arm64" "$DIR/aaudio_sink.c" -ldl

# Станция 1: Android 6 (API 23), AAudio там нет, звук выводится через OpenSL ES.
# В station-android-arm64.zip файл кладётся под именем android-pcm.
"$NDK_CLANG" --target=aarch64-linux-android23 -O2 -Wall -Wextra -s \
    -o "$DIR/android-pcm-arm64" "$DIR/../station/android-pcm.c" -lOpenSLES

# Станция 1 и Макс используют один и тот же локальный DNS-процесс.
"$NDK_CLANG" --target=aarch64-linux-android23 -O2 -Wall -Wextra -s \
    -o "$DIR/dns-stub-arm64" "$DIR/dns_stub.c"

# Модули maind для Станции 1 используют Bionic, в Linux-пакеты не входят.
for module in vqe_tap alice_mute ring_guard; do
    "$NDK_CLANG" --target=aarch64-linux-android23 -O2 -Wall -Wextra -s -shared -fPIC \
        -o "$DIR/$module.so" "$DIR/../station/$module.c" -ldl -lm
done
"$NDK_CLANG" --target=aarch64-linux-android23 -O2 -s -o "$DIR/spotcmd-arm64" "$DIR/../station/spotcmd.c" -ldl

echo "Built Android audio, Station 1 modules, spotcmd and DNS helpers in $DIR"
