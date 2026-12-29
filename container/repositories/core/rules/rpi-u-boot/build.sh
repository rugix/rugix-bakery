#!/bin/bash

set -euo pipefail

# U-Boot contains its build time. This is the release time of its source.
export SOURCE_DATE_EPOCH=1700611200

rule="/run/rugix/bakery/work/rule"
output="/run/rugix/bakery/work/outputs/files"
architecture=$(
    python3 -c 'import json, sys; print(json.load(sys.stdin)["architecture"])' \
        < /run/rugix/bakery/work/parameters.json
)

case "${architecture}" in
    arm64)
        export CROSS_COMPILE=aarch64-linux-gnu-
        variants=(arm64)
        ;;
    armhf)
        export CROSS_COMPILE=arm-linux-gnueabi-
        variants=(armhf-pi1 armhf-pi2 armhf-pi3 armhf-zerow)
        ;;
    *)
        echo "Unsupported architecture '${architecture}'." >&2
        exit 1
        ;;
esac

mkdir "${output}"
cp "${rule}/config.${architecture}.txt" "${output}/config.txt"

cd /usr/src/u-boot
for variant in "${variants[@]}"; do
    make clean
    cp "${rule}/configs/${variant}_defconfig" configs/rugix_defconfig
    make rugix_defconfig
    make -j "$(nproc)"
    cp u-boot.bin "${output}/u-boot-${variant}.bin"
done

./tools/mkimage -A arm -O linux -T script -C none -n "Rugix First Stage" \
    -d "${rule}/boot.uboot.sh" "${output}/boot.scr"
