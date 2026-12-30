# Compilers and the source of U-Boot. The snapshot provides the same compiler version for
# all target architectures on both amd64 and arm64 hosts.
FROM docker.io/library/debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

RUN set -eu; \
    snapshot=20261220T000000Z; \
    rm -f /etc/apt/sources.list.d/*; \
    for source in "debian/$snapshot trixie" "debian/$snapshot trixie-updates" \
        "debian-security/$snapshot trixie-security"; do \
        echo "deb [check-valid-until=no] http://snapshot.debian.org/archive/$source main"; \
    done > /etc/apt/sources.list; \
    apt-get -o Acquire::Retries=5 update; \
    apt-get -o Acquire::Retries=5 install -y --no-install-recommends \
        bc bison ca-certificates curl flex gcc gcc-aarch64-linux-gnu \
        gcc-arm-linux-gnueabi libc6-dev libssl-dev make python3 unzip; \
    rm -rf /var/lib/apt/lists/*

COPY source.txt /usr/src/source.txt

RUN set -eu; \
    cd /usr/src; \
    read -r version sha256 url < source.txt; \
    curl -fsSL --retry 5 -o u-boot.zip "$url"; \
    echo "$sha256  u-boot.zip" | sha256sum --strict -c -; \
    unzip -q u-boot.zip; \
    mv "u-boot-$version" u-boot; \
    rm u-boot.zip
