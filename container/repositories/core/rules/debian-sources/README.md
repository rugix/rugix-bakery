## Behavior

Archive the exact sources of all packages in the dpkg database of a root
filesystem. This includes the sources that `Built-Using`, `Static-Built-Using`,
and `X-Cargo-Built-Using` list. For example, the source package of a signed
Debian kernel only contains signatures, and `Built-Using` refers to the kernel
itself.

The rule looks for each source in this order:

1. The signed source indexes of the APT sources in the root filesystem. The rule
   enables source packages for this lookup only, so the system does not need any
   `deb-src` entries.
2. The Debian archives at [snapshot.debian.org](https://snapshot.debian.org).
3. The directories in which the APT repositories store other versions of the same
   source package. No signature covers these files, so the rule requires HTTPS.
   Rugix packages come from the Rugix releases on GitHub.

The rule verifies the SHA-256 digest of every file. It fails and lists all
missing sources if it cannot find the source of a package.

For example, archive the sources of a system from its composition:

```toml
[execution.rules.sources]
uses = "core/debian-sources"
inputs.rootfs = { input = "rootfs" }

[execution.outputs]
"sources.tar" = { rule = { node = "sources", output = "archive" } }
```

The standard system pipeline adds this rule if the system has a `sources` table.

## Exemptions

Exempt sources that you must not or cannot publish, for example, proprietary
software. Pass a TOML or JSON file as `config` that maps the names of source
packages or components to reasons:

```toml
[exemptions]
product-app = "Proprietary software of Example Inc."
```

An exemption covers all versions of a source. The rule never downloads exempt
sources, and the manifest records the reason.

## Components Outside of dpkg

`bakery-components` adds components that Rugix Bakery copies into an image
without a Debian package. The standard system pipeline sets it based on the
target. For `grub` and `u-boot`, the archive contains the upstream source and
the files that Rugix Bakery builds them with. `raspberrypi-firmware` always needs
an exemption. Raspberry Pi publishes its boot firmware without source, and Rugix
Bakery does not track the kernel source of the accompanying device trees.

The rule does not detect other software that has been installed without a Debian
package, for example, files that recipes copy or that a board support package
adds. The same applies to the systemd-boot executables of Rugix Bakery in
verified images. Set `boot-efi-source = "rootfs"` to use those of the Debian
package instead.

## Archive

| Path | Contents |
| --- | --- |
| `manifest.json` | Installed packages, their sources, and the origin and digest of each file |
| `debian/<source>/<version>/` | Files of a Debian source package. `%3a` replaces the colon after an epoch |
| `bakery/<component>/<version>/` | Upstream source of a component and its `build` files |

The manifest follows the
[JSON schema for source manifests](https://raw.githubusercontent.com/rugix/rugix-bakery/main/schemas/rugix-bakery-source-manifest.schema.json).
