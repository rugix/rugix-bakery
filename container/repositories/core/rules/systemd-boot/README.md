## Behavior

Select an unsigned systemd-boot executable. The required `architecture`
parameter accepts `amd64` or `arm64` and must match the target.

By default, `source` is `bakery`: the rule takes the executable from Rugix
Bakery, which includes systemd-boot for both architectures, independent of the
builder's architecture. Set `source` to `rootfs` to keep the bootloader at the
release of systemd that your distribution ships. The rule then takes the
unsigned file from the `rootfs` input,
`usr/lib/systemd/boot/efi/systemd-bootx64.efi` for `amd64` or
`usr/lib/systemd/boot/efi/systemd-bootaa64.efi` for `arm64`. The path must
resolve within the root filesystem. On Debian, the `systemd-boot-efi` package
installs it.

Sign the exported `image` with `core/sign-efi` before installing it on an EFI
System Partition for UEFI Secure Boot.

## Example

For example, select an AMD64 bootloader from Rugix Bakery:

```toml
uses = "core/systemd-boot"
parameters.architecture = "amd64"
```

To take it from a prepared root filesystem instead, add:

```toml
inputs.rootfs = { path = "prepared-root" }
parameters.source = "rootfs"
```

Save the invocation as `build-rule.toml` and run
`./run-bakery bake rule build-rule.toml build/result`.
