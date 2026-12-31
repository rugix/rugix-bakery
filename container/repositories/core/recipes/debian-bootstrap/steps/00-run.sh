#!/bin/bash

set -euo pipefail

case "${RUGIX_ARCH}" in
    "amd64")
        DEBIAN_ARCH="amd64"
        ;;
    "arm64")
        DEBIAN_ARCH="arm64"
        ;;
    "armv7")
        DEBIAN_ARCH="armhf"
        ;;
    "arm")
        DEBIAN_ARCH="armel"
        ;;
    *)
        echo "Unsupported architecture '${RUGIX_ARCH}'."
        exit 1
esac

OPTS=(
    "--skip=check/qemu"
    "--architectures=${DEBIAN_ARCH}"
)
MIRRORS=()

# Check whether a Debian snapshot archive provides a suite.
has_suite() {
    local url="$1/dists/$2/Release"
    local status
    local probe=()
    if [ -n "${RUGIX_INPUTS:-}" ]; then
        probe=(rugix-build lock resolve suite --request "$url" --)
    fi
    status=$(
        "${probe[@]}" curl -sSL --retry 5 --connect-timeout 30 --max-time 120 \
            -o /dev/null -w "%{http_code}" "${url}"
    ) || status="error"
    case "${status}" in
        200) return 0 ;;
        404) return 1 ;;
        *)
            echo "Unable to check for suite '$2' at '${url}' (status: ${status})." >&2
            exit 1
            ;;
    esac
}

if [ "${RECIPE_PARAM_SNAPSHOT}" = "auto" ]; then
    RECIPE_PARAM_SNAPSHOT=$(rugix-build lock resolve snapshot --request "${RECIPE_PARAM_SUITE}" -- date -u +%Y%m%dT%H%M%SZ)
fi

if [ -n "${RUGIX_INPUTS:-}" ]; then
    if [ "$(cat "$RUGIX_INPUTS/frozen")" = true ]; then
        OPTS+=('--aptopt=Acquire::Check-Valid-Until "false"')
    fi
    OPTS+=("--aptopt=Dir::Bin::Methods \"${RUGIX_INPUTS}/tools\"" '--customize-hook=rm -f "$1/etc/apt/apt.conf.d/99mmdebstrap"')
fi

if [ -n "${RECIPE_PARAM_SNAPSHOT}" ]; then
    ARCHIVE="https://snapshot.debian.org/archive/debian/${RECIPE_PARAM_SNAPSHOT}"
    SECURITY_ARCHIVE="https://snapshot.debian.org/archive/debian-security/${RECIPE_PARAM_SNAPSHOT}"

    # Release files of snapshots expire, except those of stable releases.
    DEB="deb [check-valid-until=no]"
    MIRRORS+=("${DEB} ${ARCHIVE}/ ${RECIPE_PARAM_SUITE} main")
    if has_suite "${ARCHIVE}" "${RECIPE_PARAM_SUITE}-updates"; then
        MIRRORS+=("${DEB} ${ARCHIVE}/ ${RECIPE_PARAM_SUITE}-updates main")
    fi
    # Releases before Debian 11 (Bullseye) use `<suite>/updates` for security updates.
    for security_suite in "${RECIPE_PARAM_SUITE}-security" "${RECIPE_PARAM_SUITE}/updates"; do
        if has_suite "${SECURITY_ARCHIVE}" "${security_suite}"; then
            MIRRORS+=("${DEB} ${SECURITY_ARCHIVE}/ ${security_suite} main")
            break
        fi
    done

    OPTS+=("--include=ca-certificates")
elif [ -n "${RECIPE_PARAM_MIRROR}" ]; then
    MIRRORS+=("deb [trusted=yes] ${RECIPE_PARAM_MIRROR} ${RECIPE_PARAM_SUITE} ${RECIPE_PARAM_COMPONENTS}")
fi

mmdebstrap \
    "${OPTS[@]}" \
    "${RECIPE_PARAM_SUITE}" \
    "${RUGIX_ROOT_DIR}" \
    "${MIRRORS[@]}"
