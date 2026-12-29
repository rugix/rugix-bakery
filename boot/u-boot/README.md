# U-Boot Binaries for Rugix

We put the binaries here for easier integration. `mk/mk-uboot.sh` builds them from
the source in `source.txt`. The script expects this directory at `/build/outside` in
a Debian container with cross compilers for `arm64` and `armhf`. We used packages from
the [Debian snapshot](https://snapshot.debian.org) `20240530T203940Z` of `testing`.
