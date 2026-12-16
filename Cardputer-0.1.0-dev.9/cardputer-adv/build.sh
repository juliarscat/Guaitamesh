#!/usr/bin/env bash
# Compila GuaitaMesh per al Cardputer ADV. No toca res del firmware del ThinkNode M5.
# Ús: bash cardputer-adv/build.sh [DIRECTORI_DE_SORTIDA]
set -euo pipefail
cd "$(dirname "$0")"
out="${1:-$PWD/firmware}"
export CARGO_TARGET_DIR="${GUAITAMESH_CARDPUTER_TARGET:-$PWD/target}"
mkdir -p "$CARGO_TARGET_DIR" "$out"
defaults="$CARGO_TARGET_DIR/sdkconfig.cardputer.defaults"
{
    cat sdkconfig.defaults
    printf 'CONFIG_APP_PROJECT_VER="%s"\n' "$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
    printf 'CONFIG_PARTITION_TABLE_CUSTOM_FILENAME="%s"\n' "$PWD/partitions.csv"
} > "$defaults"
export ESP_IDF_SDKCONFIG_DEFAULTS="$defaults"
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date -u +%s)}"
# MeshCore fa servir aquesta data com a hora mínima (com a la fita v2 del M5).
export GUAITAMESH_TEST_EPOCH="${GUAITAMESH_TEST_EPOCH:-$SOURCE_DATE_EPOCH}"
# Cap ruta local dins del binari.
sep=$'\x1f'
flags="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
flags+="${sep}--remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=/rustup"
flags+="${sep}--remap-path-prefix=$(cd .. && pwd)=/guaitamesh"
export CARGO_ENCODED_RUSTFLAGS="$flags"
cargo build --release --bin guaitamesh-cardputer

release="$CARGO_TARGET_DIR/xtensa-esp32s3-espidf/release"
boot=$(find "$release" -name bootloader.bin -path '*bootloader*' | head -1)
part=$(find "$release" -name partition-table.bin | head -1)
esptool --chip esp32s3 elf2image --flash-mode dio --flash-freq 80m --flash-size 8MB \
    -o "$out/GuaitaMesh_CardputerAdv_app.bin" "$release/guaitamesh-cardputer"
cp "$boot" "$out/GuaitaMesh_CardputerAdv_bootloader.bin"
cp "$part" "$out/GuaitaMesh_CardputerAdv_particions.bin"
esptool --chip esp32s3 merge-bin -o "$out/GuaitaMesh_CardputerAdv_full.bin" \
    --flash-mode dio --flash-freq 80m --flash-size 8MB \
    0x0 "$out/GuaitaMesh_CardputerAdv_bootloader.bin" \
    0x8000 "$out/GuaitaMesh_CardputerAdv_particions.bin" \
    0x10000 "$out/GuaitaMesh_CardputerAdv_app.bin"
(cd "$out" && sha256sum GuaitaMesh_CardputerAdv_*.bin > SHA256SUMS.txt)
if grep -aq '/home/' "$out"/*.bin; then printf 'Hi ha rutes locals dins les imatges\n' >&2; exit 1; fi
printf 'Imatges a %s\n' "$out"
