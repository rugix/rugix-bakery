#!/bin/bash

set -euo pipefail

mkimage -A arm -O linux -T script -C none -n "Rugix Second Stage" \
    -d "${RECIPE_DIR}/files/second.uboot.sh" "${RUGIX_LAYER_DIR}/roots/boot/second.scr"
