#!/usr/bin/env bash
set -euo pipefail

if [[ $# < 1 || $# > 2 ]]; then
    printf 'Ús: %s DIRECTORI_DE_SORTIDA [p0|p1|p2|p3|p4|p4tx|p4msg|p5|p6|p6tx|p7|p8|p9|v2]\n' "$0" >&2
    exit 2
fi
mkdir -p "$1"
output=$(cd "$1" && pwd)
cd "$(dirname "$0")/../.."
release="${GUAITAMESH_TARGET_DIR:-$PWD/target/thinknode-m5-p0}/xtensa-esp32s3-espidf/release"
idf_images="$release"
if [[ ! -f "$idf_images/bootloader.bin" ]]; then
    idf_images="$release/build"
fi
esptool="${GUAITAMESH_ESPTOOL:-esptool}"
stage="${2:-p0}"
case "$stage" in
    p0|p1|p2|p3|p4|p4tx|p4msg|p5|p6|p6tx|p7|p8|p9|v2) ;;
    *) printf 'Fita no admesa: %s\n' "$stage" >&2; exit 2 ;;
esac
prefix="GuaitaMesh_ThinkNodeM5_${stage^^}"
binary_stage="$stage"
if [[ "$stage" == p6tx || "$stage" == p7 || "$stage" == p8 || "$stage" == p9 ]]; then binary_stage=p6; fi
binary="guaitamesh-$binary_stage"
if [[ "$stage" == v2 ]]; then binary=guaitamesh; fi
"$esptool" --chip esp32s3 elf2image --flash-mode dio --flash-freq 80m --flash-size 4MB \
    -o "$output/${prefix}_app.bin" "$release/$binary"
cp "$idf_images/bootloader.bin" "$output/${prefix}_bootloader.bin"
cp "$idf_images/partition-table.bin" "$output/${prefix}_particions.bin"
"$esptool" --chip esp32s3 merge-bin -o "$output/${prefix}_full.bin" \
    0x0 "$output/${prefix}_bootloader.bin" \
    0x8000 "$output/${prefix}_particions.bin" \
    0x10000 "$output/${prefix}_app.bin"
