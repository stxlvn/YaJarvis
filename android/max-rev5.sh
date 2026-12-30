#!/system/bin/sh
# Foreground preview for a YNDX-00053 with an already authorized Android shell.
# No boot hooks, network changes, background installation or system process management.
set -eu
umask 077
die() { echo "Max rev5: $*" >&2; exit 1; }
mode=${1:---check}
case "$mode" in
    --check|--panel|--voice) ;;
    *) die 'Usage: max-rev5.sh [--check | --panel | --voice]' ;;
esac
[ "$#" -le 1 ] || die 'Expected a single mode'
cd "$(dirname "$0")"
base=$(pwd -P)
[ "$(id -u)" = 2000 ] || die 'Run from an authorized Android shell (UID 2000), without root'
[ "$(getprop ro.product.model)" = yandexstation_2 ] || die 'Unexpected platform'
case "$(getprop ro.boot.hardware.revision)" in
    5|rev5) ;;
    *) die 'Expected hardware revision 5' ;;
esac
[ "$(getprop ro.build.version.sdk)" = 28 ] || die 'This preview targets Android 9 (API 28)'
[ "$(getprop ro.product.cpu.abi)" = arm64-v8a ] || die 'Expected arm64-v8a'
[ -w "$base" ] || die 'Bundle directory is not writable'
[ "${#base}" -le 80 ] || die 'Use a shorter path for the microphone socket'
for bin in jarvisd vqe-bridge mini1-pcm aaudio-sink spotcmd; do
    if [ "$bin" = spotcmd ] && [ ! -e "$bin" ] && [ ! -L "$bin" ]; then continue; fi
    [ -f "$bin" ] && [ -x "$bin" ] && [ ! -L "$bin" ] || die "Missing or not executable: $bin"
done
for flag in no-alice no-mic jarvisd.sh; do
    [ ! -e "$flag" ] || die "Unexpected $flag, use a separate preview directory"
done
export ANDROID_DATA=/data ANDROID_ROOT=/system
unset LD_LIBRARY_PATH JARVIS_READY_PATH JARVIS_DNS_PORT
export JARVIS_NO_AUTOUPDATE=1 JARVIS_NO_COUNTER=1
version=$(./jarvisd --version) || die 'Could not load the core'
./vqe-bridge --help >/dev/null || die 'Could not load the microphone bridge'
./aaudio-sink </dev/null || die 'Could not load the player'
echo "Max rev5, API 28, ARM64. YaJarvis $version. Files checked, audio not tested."
[ "$mode" != --check ] || exit 0

run="$base/.max-run"
mkdir "$run" || die 'Another session or leftover .max-run directory'
core=''
bridge=''
cleanup() {
    trap - EXIT INT TERM HUP
    for pid in "$bridge" "$core"; do
        [ -n "$pid" ] || continue
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
    rm -f "$run/mic.sock" "$run/multi.sock" "$run/raw_mic.sock"
    rmdir "$run" || true
}
trap 'cleanup' EXIT
trap 'exit 130' INT TERM HUP
export TMPDIR="$base"
echo 'Local panel 127.0.0.1:8081. Ctrl+C stops this session.'
./jarvisd -data "$base" -listen 127.0.0.1:8081 -mic "$run/mic.sock" &
core=$!
if [ "$mode" = --voice ]; then
    echo 'Voice enabled for this session. The selected provider can receive speech after activation.'
    attempts=0
    until [ -S "$run/mic.sock" ]; do
        kill -0 "$core" 2>/dev/null || die 'Core failed to start'
        attempts=$((attempts+1))
        [ "$attempts" -le 15 ] || die 'Microphone socket did not appear'
        sleep 1
    done
    ./vqe-bridge --sock "$run/mic.sock" --fallback-port 0 --first-frame-timeout 15 &
    bridge=$!
fi
while kill -0 "$core" 2>/dev/null; do
    if [ -n "$bridge" ]; then
        kill -0 "$bridge" 2>/dev/null || die 'Microphone bridge stopped'
    fi
    sleep 1
done
cleanup
die 'Core stopped'
