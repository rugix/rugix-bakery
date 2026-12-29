## Behavior

Select an unsigned GRUB executable that implements Rugix's boot flow. It loads
`/EFI/rugpi/grub.cfg` or `/rugpi/grub.cfg`, which `core/initialize-boot` installs.
The required `architecture` parameter accepts `amd64` or `arm64` and must match the
target.

With `source = "bakery"`, the executable comes from Rugix Bakery. It consists of
unmodified GRUB modules from Debian 13 (Trixie).

With `source = "rootfs"`, the rule assembles the executable from the tools and
modules in the `rootfs` input. The system then determines the version of GRUB, which
also covers the security updates of its distribution. The root filesystem needs the
package `grub-efi-amd64-bin` or `grub-efi-arm64-bin`. For example, a system graph can
use this node:

```toml
[systems.device.rules.grub]
uses = "core/grub-efi"
inputs.rootfs = { input = "rootfs" }
parameters.architecture = "amd64"
parameters.source = "rootfs"
```

Systems for the target `generic-grub-efi` do not need this node. Set the option
`grub-source` instead:

```toml
[systems.device.options]
grub-source = "rootfs"
```
