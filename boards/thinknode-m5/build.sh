#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."

stage="${1:-p0}"
# Fita v2: GuaitaMesh 2.0 en desenvolupament. Parteix de p9 i hi afegeix
# compilacions reproduïbles (sense data de compilació a la imatge).
base_stage="$stage"
if [[ "$stage" == v2 ]]; then base_stage=p9; fi
case "$stage" in
    p0|p1|p2|p3|p4|p4tx|p4msg|p5|p6|p6tx|p7|p8|p9|v2) ;;
    *) printf 'Fita no admesa: %s\n' "$stage" >&2; exit 2 ;;
esac
export CARGO_TARGET_DIR="${GUAITAMESH_TARGET_DIR:-$PWD/target/thinknode-m5-p0}"
mkdir -p "$CARGO_TARGET_DIR"
export ESP_IDF_SDKCONFIG_DEFAULTS="$CARGO_TARGET_DIR/sdkconfig.thinknode-m5.defaults"
{
    cat boards/thinknode-m5/sdkconfig.defaults
    if [[ "$base_stage" == p4 || "$base_stage" == p4tx || "$base_stage" == p4msg || "$base_stage" == p5 || "$base_stage" == p6 || "$base_stage" == p6tx || "$base_stage" == p7 || "$base_stage" == p8 || "$base_stage" == p9 ]]; then
        printf "CONFIG_ESP_MAIN_TASK_STACK_SIZE=16384\n"
    fi
    if [[ "$base_stage" == p7 || "$base_stage" == p8 || "$base_stage" == p9 ]]; then
        printf '%s\n' CONFIG_BT_ENABLED=y CONFIG_BT_NIMBLE_ENABLED=y CONFIG_BT_NIMBLE_MAX_CONNECTIONS=1 CONFIG_BT_NIMBLE_NVS_PERSIST=y
    fi
    if [[ "$base_stage" == p8 || "$base_stage" == p9 ]]; then
        # Admin replies and MeshCore contact edits run on the NimBLE host task;
        # 8 KB overflowed on the M5 (Interrupt WDT on a corrupted NimBLE mutex).
        printf '%s\n' CONFIG_BT_NIMBLE_HOST_TASK_STACK_SIZE=16384 CONFIG_BT_NIMBLE_ATT_PREFERRED_MTU=512
        # The MeshCore companion state (contacts, queues) is built on the main task:
        # P8 needs more than the 16 KB that P4–P7 used (Guru Meditation at boot).
        printf '%s\n' CONFIG_ESP_MAIN_TASK_STACK_SIZE=32768
    fi
    if [[ "$stage" == v2 ]]; then
        # Reproduïble: la data i l'hora de compilació no entren a la imatge.
        # PSRAM octal de 8 MB integrada a l'ESP32-S3R8 del M5; si no hi és, arrenca igual.
        printf '%s\n' CONFIG_SPIRAM=y CONFIG_SPIRAM_MODE_OCT=y CONFIG_SPIRAM_SPEED_80M=y \
            CONFIG_SPIRAM_IGNORE_NOTFOUND=y CONFIG_SPIRAM_USE_MALLOC=y CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL=4096
        # Volcat de memòria a la partició coredump per diagnosticar fallades.
        printf '%s\n' CONFIG_ESP_COREDUMP_ENABLE_TO_FLASH=y CONFIG_ESP_COREDUMP_DATA_FORMAT_ELF=y \
            CONFIG_ESP_COREDUMP_CHECKSUM_CRC32=y
        # PKI i bústia: més marge per al fil de NimBLE (a la F4 en van quedar 2,7 KB lliures de 16 KB).
        printf '%s\n' CONFIG_BT_NIMBLE_HOST_TASK_STACK_SIZE=24576
        # Gestió d'energia: només DFS (vegeu `apply_energy`), sense son lleuger automàtic.
        printf '%s\n' CONFIG_PM_ENABLE=y
        printf '%s\n' CONFIG_APP_COMPILE_TIME_DATE=n CONFIG_APP_PROJECT_VER_FROM_CONFIG=y
        # La versió ve de Cargo.toml, no de `git describe` (que depèn de l'estat local).
        printf 'CONFIG_APP_PROJECT_VER="%s"\n' "$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
    fi
    partitions=partitions.thinknode-m5-p0.csv
    if [[ "$stage" == v2 ]]; then partitions=partitions.thinknode-m5-v2.csv; fi
    printf 'CONFIG_PARTITION_TABLE_CUSTOM_FILENAME="%s"\n' "$PWD/$partitions"
} > "$ESP_IDF_SDKCONFIG_DEFAULTS"

if [[ "$base_stage" == p4tx || "$base_stage" == p4msg || "$base_stage" == p6tx || "$base_stage" == p7 || "$base_stage" == p8 || "$base_stage" == p9 ]]; then
    if [[ "$stage" == v2 ]]; then
        # Data del darrer commit: la mateixa font dona la mateixa imatge.
        export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date -u +%s)}"
        export GUAITAMESH_TEST_EPOCH="${GUAITAMESH_TEST_EPOCH:-$SOURCE_DATE_EPOCH}"
    fi
    export GUAITAMESH_TEST_EPOCH="${GUAITAMESH_TEST_EPOCH:-$(date -u +%s)}"
fi

if [[ "$stage" == v2 ]]; then
    # Privadesa i reproductibilitat: cap ruta local (usuari, carpeta personal)
    # no queda dins del binari, ni als missatges de panic de Rust.
    sep=$'\x1f'
    flags="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
    flags+="${sep}--remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=/rustup"
    flags+="${sep}--remap-path-prefix=$PWD=/guaitamesh"
    export CARGO_ENCODED_RUSTFLAGS="$flags"
fi

binary_stage="$stage"
feature_stage="$stage"
if [[ "$base_stage" == p6tx || "$base_stage" == p7 || "$base_stage" == p8 || "$base_stage" == p9 ]]; then binary_stage=p6; fi
# P8 extends the P7 feature set (apps) without a separate Cargo feature.
if [[ "$base_stage" == p8 || "$base_stage" == p9 ]]; then feature_stage=p7; fi

binary="guaitamesh-$binary_stage"
if [[ "$stage" == v2 ]]; then feature_stage=v2; binary=guaitamesh; fi
cargo build --locked --release --no-default-features --features "thinknode-m5-$feature_stage" --bin "$binary"
