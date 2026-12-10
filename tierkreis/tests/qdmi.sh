#!/usr/bin/env bash
set -euo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
source_dir=${QDMI_SOURCE_DIR:-"$repo/../qdmi-sys/vendor/QDMI"}
mkdir -p "$repo/target"
build=$(mktemp -d "$repo/target/qdmi-test.XXXXXX")
trap 'rm -rf -- "$build"' EXIT

cmake -S "$source_dir" -B "$build" -DCMAKE_BUILD_TYPE=Release \
  -DBUILD_QDMI_TESTS=OFF -DBUILD_QDMI_EXAMPLES=ON -DBUILD_QDMI_TEMPLATES=OFF \
  -DBUILD_QDMI_DOCS=OFF -DBUILD_CXX_QDMI_TESTS=OFF
cmake --build "$build" --parallel 2 --target qdmi_example_driver cxx-qdmi-device

device_dir="$build/examples/device/src"
"${CXX:-c++}" -std=c++20 -shared -fPIC -I "$device_dir/include" \
  "$repo/tierkreis/tests/qdmi_device.cpp" -o "$build/libtierkreis_qdmi_device.so"

export QDMI_DRIVER_LIB_DIR="$build/examples/driver"
export QDMI_DRIVER_LIB_NAME=qdmi_example_driver
export LD_LIBRARY_PATH="$QDMI_DRIVER_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export QDMI_CONF="$build/qdmi.conf"
export TKR_QDMI_TEST_TOKEN=token
printf '%s CXX tierkreis.example\n%s CXX tierkreis.test\n' \
  "$device_dir/libcxx-qdmi-device.so" "$build/libtierkreis_qdmi_device.so" > "$QDMI_CONF"

cd "$repo"
case "$1" in
  test) cargo test --locked -p tierkreis --features qdmi --lib qdmi -- --include-ignored ;;
  lint) cargo clippy --locked -p tierkreis --all-features --all-targets --no-deps -- -D warnings ;;
  *) exit 2 ;;
esac
