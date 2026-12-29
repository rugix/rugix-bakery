# GRUB Binaries for Rugix

We put the binaries here for easier integration. `mk/mk-grub.sh` builds them from the
source in `source.txt`. The script expects this directory at `/build/outside` in a
Debian container with cross compilers for `arm64` and `amd64`.

The build is not reproducible, so the output differs from the binaries that Rugix
Bakery ships and does not match `checksums.txt`.
