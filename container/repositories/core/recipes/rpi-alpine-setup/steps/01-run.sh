#!/bin/sh

BOOT_DIR="${RUGIX_LAYER_DIR}/roots/boot"

set -eu
for file in start4.elf fixup4.dat; do
    url="https://github.com/raspberrypi/firmware/raw/master/boot/$file"
    if [ -n "${RUGIX_INPUTS:-}" ]; then
        rugix-build lock fetch "$file" --url "$url" --output "$BOOT_DIR/$file"
    else
        wget -O "$BOOT_DIR/$file" "$url"
    fi
done
