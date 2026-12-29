# U-Boot Binaries for Rugix

We put the binaries here for easier integration. `mk/mk-uboot.sh` builds them from
the source in `source.txt`. The script expects this directory at `/build/outside` in
a Debian container with cross compilers for `arm64` and `armhf`. We used packages from
the [Debian snapshot](https://snapshot.debian.org) `20240530T203940Z` of `testing`.

In this environment on an `amd64` host, most files match `checksums.txt`. Two
binaries differ:

- `u-boot-arm64.bin` was built with GCC 13.2.0-25, the native compiler of `arm64`
  hosts in the snapshot. The cross compiler for `amd64` hosts is GCC 13.2.0-12.
- `u-boot-armhf-zerow.bin` was apparently built without `CONFIG_SHA1` and
  `CONFIG_SHA256`. A build without them is 16 bytes smaller than the binary, and a
  build with them is 17 KB larger. We have not found the exact configuration.
