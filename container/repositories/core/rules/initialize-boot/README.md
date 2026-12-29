Initialize one of Rugix's predefined boot flows before sizing or creating its
filesystems. The rule copies both input trees, installs bootloader or firmware
files into the configuration tree, and adds the bootstrap marker.

For example:

```toml
[execution.rules.grub]
uses = "core/grub-efi"
parameters.architecture = "amd64"

[execution.rules.boot]
uses = "core/initialize-boot"
inputs.boot = { path = "prepared-boot" }
inputs.config = { path = "prepared-config" }
inputs.bootloader.tree."EFI/BOOT/BOOTX64.efi" = { rule = { node = "grub", output = "image" } }
parameters.target = "generic-grub-efi"
```

The supported boot flows are GRUB EFI, Raspberry Pi tryboot, and Raspberry Pi
U-Boot. The `bsp` and `unknown` targets retain the supplied trees without
installing a predefined boot flow.

`generic-grub-efi` and `rpi-uboot` need the files of their bootloader in the
`bootloader` input. Use `core/grub-efi` and `core/rpi-u-boot` to create them. Other
targets ignore the input. Raspberry Pi firmware comes from the Rugix Bakery runtime,
which contributes to the rule's cache identity.

Use these output trees when resolving dynamic partition capacities. Once the
partition table exists, `core/prepare-boot` patches the root partition reference.
