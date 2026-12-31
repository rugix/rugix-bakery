#!/bin/bash

set -euo pipefail

GITHUB_REPO="rugix/rugix"

# Determine the Rust target triple based on architecture and libc.
if [ "${RECIPE_PARAM_USE_MUSL}" = "true" ]; then
    LIBC="musl"
    case "${RUGIX_ARCH}" in
        "amd64")
            TARGET="x86_64-unknown-linux-musl"
            ;;
        "arm64")
            TARGET="aarch64-unknown-linux-musl"
            ;;
        "armv7")
            TARGET="armv7-unknown-linux-musleabihf"
            ;;
        "armhf")
            TARGET="arm-unknown-linux-musleabihf"
            ;;
        "arm")
            TARGET="arm-unknown-linux-musleabi"
            ;;
        *)
            echo "Unsupported architecture '${RUGIX_ARCH}' (MUSL)."
            exit 1
    esac
else
    LIBC="gnu"
    case "${RUGIX_ARCH}" in
        "amd64")
            TARGET="x86_64-unknown-linux-gnu"
            ;;
        "arm64")
            TARGET="aarch64-unknown-linux-gnu"
            ;;
        "armv7")
            TARGET="armv7-unknown-linux-gnueabihf"
            ;;
        "armhf")
            TARGET="arm-unknown-linux-gnueabihf"
            ;;
        "arm")
            TARGET="arm-unknown-linux-gnueabi"
            ;;
        *)
            echo "Unsupported architecture '${RUGIX_ARCH}' (GNU)."
            exit 1
    esac
fi

download() {
    if [ -n "${RUGIX_INPUTS:-}" ]; then
        rugix-build lock fetch binary --url "$1" --output "$2"
    else
        curl -fSL -o "$2" "$1"
    fi
}

register_ctrl() {
    local version="$1" source="$2"
    shift 2
    rugix-build component add rugix-ctrl \
        --version "$version" --architecture "${deb_arch:-$RUGIX_ARCH}" \
        --license "MIT OR Apache-2.0" --homepage https://rugix.org \
        --source-url "https://github.com/$GITHUB_REPO/archive/$source.tar.gz" \
        --file /usr/bin/rugix-ctrl "$@"
}

install_from_container() {
    local dir="/usr/share/rugix/binaries/$TARGET" version revision
    cp "$dir/rugix-ctrl" "$RUGIX_ROOT_DIR/usr/bin"
    version=$(cat "$dir/rugix-ctrl.version")
    revision=$(cat "$dir/rugix-ctrl.revision")
    register_ctrl "${version#v}" "$revision" --notice "$dir/LICENSE-MIT" --notice "$dir/LICENSE-APACHE" \
        --sbom "$dir/rugix-ctrl.cdx.json"
}

install_from_tar() {
    local version="$1"
    local url="https://github.com/${GITHUB_REPO}/releases/download/${version}/binaries-${TARGET}.tar"
    echo "Downloading ${url}..."
    local tmpdir
    tmpdir=$(mktemp -d)
    download "${url}" "${tmpdir}/binaries.tar"
    tar -xf "${tmpdir}/binaries.tar" -C "${tmpdir}"
    cp "${tmpdir}/rugix-ctrl" "${RUGIX_ROOT_DIR}/usr/bin"
    register_ctrl "${version#v}" "refs/tags/$version"
    rm -rf "${tmpdir}"
}

install_from_deb() {
    local version="$1"
    # Convert version tag to deb version: strip 'v' prefix, replace first '-' with '+'.
    local deb_version
    deb_version=$(echo "${version}" | sed 's/^v//; s/-/+/')
    # Map architecture to deb architecture.
    local deb_arch
    case "${RUGIX_ARCH}" in
        "amd64") deb_arch="amd64" ;;
        "arm64") deb_arch="arm64" ;;
        "armv7") deb_arch="armhf" ;;
        *)
            echo "No .deb package available for architecture '${RUGIX_ARCH}', falling back to tar."
            install_from_tar "${version}"
            return
            ;;
    esac
    mkdir -p "${RUGIX_ROOT_DIR}/tmp"
    local base_url="https://github.com/${GITHUB_REPO}/releases/download/${version}"
    local ctrl_deb="rugix-ctrl-${LIBC}_${deb_version}_${deb_arch}.deb"
    echo "Downloading ${base_url}/${ctrl_deb}..."
    download "${base_url}/${ctrl_deb}" "${RUGIX_ROOT_DIR}/tmp/${ctrl_deb}"
    register_ctrl "$deb_version" "refs/tags/$version" --package "rugix-ctrl-$LIBC"
}

resolve_version() {
    local version="$1"
    # If version matches a major version prefix (e.g., "v1", "v2"), resolve via GitHub API.
    if echo "${version}" | grep -qE '^v[0-9]+$'; then
        echo "Resolving latest release for ${version}..." >&2
        local resolved
        resolved=$(curl -fSs "https://api.github.com/repos/${GITHUB_REPO}/releases?per_page=100" |
            jq -r --arg prefix "${version}." \
                '[.[] | select((.draft | not) and (.tag_name | startswith($prefix)))]
                 | sort_by(.published_at)
                 | last
                 | .tag_name')
        if [ -z "${resolved}" ] || [ "${resolved}" = "null" ]; then
            echo "No release found matching '${version}.*'." >&2
            exit 1
        fi
        echo "Resolved to ${resolved}." >&2
        echo "${resolved}"
    else
        echo "${version}"
    fi
}

if [ "${RECIPE_PARAM_VERSION}" = "container" ]; then
    install_from_container
else
    if [ -n "${RUGIX_INPUTS:-}" ]; then
        export GITHUB_REPO
        export -f resolve_version
        VERSION=$(rugix-build lock resolve version --request "${RECIPE_PARAM_VERSION}" -- bash -eu -o pipefail -c 'resolve_version "$RECIPE_PARAM_VERSION"')
    else
        VERSION=$(resolve_version "${RECIPE_PARAM_VERSION}")
    fi
    if [ -x "${RUGIX_ROOT_DIR}/usr/bin/dpkg" ]; then
        install_from_deb "${VERSION}"
    else
        install_from_tar "${VERSION}"
    fi
fi
