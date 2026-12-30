#!/bin/bash

# Assemble a GRUB image from the modules of the Debian packages `grub-efi-*-bin`.
#
# Usage: build.sh <architecture> <output>

set -euo pipefail

# These are the modules of Debian's own images, `hashsum` to check the SHA-1 hashes of
# environment files, and `tar` to read the memdisk.
modules="
    all_video
    boot
    btrfs
    cat
    chain
    configfile
    cryptodisk
    echo
    efifwsetup
    efinet
    ext2
    f2fs
    fat
    font
    gcry_arcfour
    gcry_blowfish
    gcry_camellia
    gcry_cast5
    gcry_crc
    gcry_des
    gcry_dsa
    gcry_idea
    gcry_md4
    gcry_md5
    gcry_rfc2268
    gcry_rijndael
    gcry_rmd160
    gcry_rsa
    gcry_seed
    gcry_serpent
    gcry_sha1
    gcry_sha256
    gcry_sha512
    gcry_tiger
    gcry_twofish
    gcry_whirlpool
    gettext
    gfxmenu
    gfxterm
    gfxterm_background
    gzio
    halt
    hashsum
    help
    hfsplus
    iso9660
    jfs
    jpeg
    keystatus
    linux
    loadenv
    loopback
    ls
    lsefi
    lsefimmap
    lsefisystab
    lssal
    luks
    luks2
    lvm
    mdraid09
    mdraid1x
    memdisk
    minicmd
    normal
    ntfs
    part_apple
    part_gpt
    part_msdos
    password_pbkdf2
    png
    probe
    raid5rec
    raid6rec
    reboot
    regexp
    search
    search_fs_file
    search_fs_uuid
    search_label
    serial
    sleep
    smbios
    squash4
    tar
    test
    true
    video
    xfs
    zfs
    zfscrypt
    zfsinfo
"

architecture=$1
output=$2
directory=$(dirname "$0")

case "${architecture}" in
    amd64)
        format="x86_64-efi"
        modules+=" cpuid play tpm"
        ;;
    arm64)
        format="arm64-efi"
        ;;
    *)
        echo "Unsupported architecture '${architecture}'." >&2
        exit 1
        ;;
esac

if [ ! -e "/usr/lib/grub/${format}/moddep.lst" ]; then
    echo "GRUB modules are missing. Install 'grub-efi-${architecture}-bin'." >&2
    exit 1
fi

# GRUB only supports `if` and other commands in a configuration from a memdisk. A tar
# archive is reproducible, unlike a FAT filesystem.
memdisk="${output}.memdisk"
tar --format=ustar --mtime=@0 --owner=0 --group=0 --numeric-owner --mode=644 \
    -C "${directory}" -cf "${memdisk}" grub.cfg

# shellcheck disable=SC2086
grub-mkimage \
    -O "${format}" \
    -o "${output}" \
    -p "/EFI/rugpi" \
    -c "${directory}/bootstrap.cfg" \
    -m "${memdisk}" \
    ${modules}
rm "${memdisk}"
