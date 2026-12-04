#!/usr/bin/env bash
# Build for the selected Android ABI, then run on an explicit disposable emulator.
set -euo pipefail
if [[ $# != 3 ]]; then
  echo "usage: $0 {build|run} {x86_64|arm64-v8a} test-binary" >&2
  exit 2
fi
abi=$2
binary=$3
[[ $binary = /* ]] || binary="$PWD/$binary"
case "$abi" in
  x86_64) arch=amd64; triple=x86_64-linux-android ;;
  arm64-v8a) arch=arm64; triple=aarch64-linux-android ;;
  *) echo "Unsupported Android ABI: $abi" >&2; exit 2 ;;
esac

case "$1" in
  build)
    case "$(uname -s)" in
      Linux) host=linux-x86_64 ;;
      Darwin) host=darwin-x86_64 ;;
      *) echo 'Use a Linux x86_64 or macOS Android NDK toolchain' >&2; exit 2 ;;
    esac
    cc="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME}/toolchains/llvm/prebuilt/$host/bin/${triple}21-clang"
    cd "$(dirname "$0")/../android/core/src/main/golang"
    GOOS=android GOARCH="$arch" CGO_ENABLED=1 CC="$cc" CXX="${cc}++" \
      go test -mod=readonly -tags=foss,with_gvisor,cmfa -c -o "$binary" ./native/tun
    ;;
  run)
    if [[ ! ${ANDROID_SERIAL:-} =~ ^emulator-[0-9]+$ ]]; then
      echo 'Select a disposable emulator with ANDROID_SERIAL=emulator-<port>' >&2; exit 2
    fi
    adb=("${ANDROID_HOME:?Set ANDROID_HOME}/platform-tools/adb" -s "$ANDROID_SERIAL")
    actual=$("${adb[@]}" shell -T getprop ro.product.cpu.abi)
    if [[ $actual != "$abi" || $("${adb[@]}" shell -T getprop ro.kernel.qemu) != 1 ]]; then
      echo "Expected an Android $abi emulator; found $ANDROID_SERIAL (ABI $actual)" >&2; exit 1
    fi
    remote=$("${adb[@]}" shell -T mktemp -d /data/local/tmp/vergen-tun.XXXXXX)
    [[ $remote =~ ^/data/local/tmp/vergen-tun\.[[:alnum:]]+$ ]]
    log=$(mktemp)
    trap 'rm -f "$log"; "${adb[@]}" shell -T rm -rf "$remote" >/dev/null || true' EXIT
    "${adb[@]}" push "$binary" "$remote/tun.test"
    "${adb[@]}" shell -T chmod 700 "$remote/tun.test"
    "${adb[@]}" shell -T "$remote/tun.test" -test.v -test.timeout=60s | tee "$log"
    # Empty test tables and skipped tests can exit zero. Require the paths at risk.
    for name in TestStartBorrowsFDOnFailure \
      TestStartBorrowsFDOnFailure/{invalid_gateway,invalid_DNS,stack_rejects_prefix_after_adopting_fd} \
      TestRunningTunnelOwnsOnlyItsDuplicate; do
      if ! grep -Fq -- "--- PASS: $name (" "$log"; then
        echo "Required Android test did not pass: $name" >&2; exit 1
      fi
    done
    ;;
  *) echo "Unknown test action: $1" >&2; exit 2 ;;
esac
