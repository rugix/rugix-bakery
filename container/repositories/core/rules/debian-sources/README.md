## Behavior

Archive the sources of all packages in the dpkg database of a root filesystem.
Most systems do not need to use this rule directly. Add a `sources` table to the
system instead, as described in
[Source Archives](https://rugix.org/docs/bakery/next/source-archives).

A binary package names its source package and version. It can also name the
sources of code from other packages that it contains, in the fields
`Built-Using`, `Static-Built-Using`, and `X-Cargo-Built-Using`. For example, the
source package of a signed Debian kernel contains the signatures and their
packaging, and `Built-Using` refers to the source of the kernel itself. The rule
archives all of these sources in the versions that the packages name.

The rule looks for each source in this order:

1. The source indexes of the APT sources in the root filesystem. The rule enables
   source packages for this lookup only, so the system does not need any
   `deb-src` entries. APT verifies the indexes with the keys that the system
   configures for each source, but also accepts expired indexes and keys, which
   snapshots and archived releases need. It accepts unsigned indexes only from
   APT sources with options that allow them, for example, `trusted=yes`.
2. The Debian archives at [snapshot.debian.org](https://snapshot.debian.org), which
   also keep the source packages that Debian has removed from its other servers.
3. The directories in which the APT repositories store other versions of the same
   source package. Repositories often keep files there that their indexes no
   longer list.

The source of Rugix packages comes from the Rugix releases on GitHub.

Each index or source package description lists the SHA-256 digests of the source
files, and the rule rejects files that do not match. If an index lists files that
the repository does not provide, the rule tries the other locations. It then only
accepts files with the names and digests from the index, except for the source
package description, which repositories may sign again. Descriptions from the
last two locations and from GitHub are not covered by a verified index. The rule
relies on HTTPS to authenticate them.

The rule fails and lists all missing sources if it cannot find the source of a
package. If it cannot check snapshot.debian.org or GitHub for a source, it stops
with the error instead. It also fails if no location provides all
files that a source package description lists, or if two APT repositories provide
different sources with the same name and version.

The rule cannot detect a modified package that uses the version of the original package,
so give modified packages their own versions.

The rule passes credentials in the URL of an APT source to the repository, but
does not write them to the archive. Downloads of source files do not support
credentials from `/etc/apt/auth.conf` and APT sources that use other protocols
than HTTP and HTTPS.

For example, a graph rule with a directory input named `rootfs` can archive its
sources with this node:

```toml
[execution.rules.sources]
uses = "core/debian-sources"
inputs.rootfs = { input = "rootfs" }

[execution.outputs]
"sources.tar" = { rule = { node = "sources", output = "archive" } }
```

## Exemptions

An exemption leaves a source out of the archive. Pass a TOML or JSON file as
`config` that lists the names of source packages and components with your
reasons:

```toml
[exemptions.debian]
product-app = "Proprietary software of Example Inc."

[exemptions.bakery]
raspberrypi-firmware = "Binary firmware under the license of Raspberry Pi."
```

An exemption applies to all versions of a source. The rule never downloads
exempt sources, and the manifest records the reasons.

## Components Outside of dpkg

`bakery-components` adds components that Rugix Bakery copies into an image
without a Debian package. The standard system pipeline sets it based on the
target. For these components, the archive contains the source and the parts of the core
repository that build them:

- `grub`: the Debian source package of the GRUB modules in Rugix Bakery and the rule
  `core/grub-efi`. A system with `grub-source = "rootfs"` does not need this component
  because the dpkg database lists its GRUB packages.
- `u-boot`: the upstream source and the rule `core/rpi-u-boot` with its tooling
  environment.

`raspberrypi-firmware` always needs an exemption. Raspberry Pi publishes its boot
firmware without source, and Rugix Bakery does not track the kernel source of the
accompanying device trees.

The rule does not detect other software without a Debian package, for example:

- Files that recipes copy. In the core repository, `core/rpi-include-firmware`
  copies bootloader firmware, and `core/rugix-ctrl` copies the Rugix Ctrl
  executable for architectures without a Debian package and for
  `version = "container"`.
- Files that a board support package adds.
- The systemd-boot and EFI stub executables that verified EFI images use by
  default. To use those of the Debian package, see
  [Take systemd-boot and the EFI Stub from the Root Filesystem](../image-efi-verified/README.md#take-systemd-boot-and-the-efi-stub-from-the-root-filesystem).

## Archive

| Path | Contents |
| --- | --- |
| `manifest.json` | Installed packages, their sources, and the digest and download URL of each file |
| `debian/<source>/<version>/` | Files of a Debian source package. `%3a` replaces the colon after an epoch |
| `bakery/<component>/<version>/` | Source of a component and its `build` files |

The manifest follows the
[JSON schema for source manifests](https://raw.githubusercontent.com/rugix/rugix-bakery/main/schemas/rugix-bakery-source-manifest.schema.json).
