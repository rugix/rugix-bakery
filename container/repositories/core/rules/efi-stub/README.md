## Behavior

Select an unsigned systemd EFI stub. The required `architecture` parameter
accepts `amd64` or `arm64` and must match the kernel.

By default, `source` is `bakery`: the rule takes the stub from Rugix Bakery,
which includes stubs for both architectures, independent of the builder's
architecture. Set `source` to `rootfs` to keep the stub at the release of
systemd that your distribution ships. The rule then takes the unsigned file from
the `rootfs` input, `usr/lib/systemd/boot/efi/linuxx64.efi.stub` for `amd64` or
`usr/lib/systemd/boot/efi/linuxaa64.efi.stub` for `arm64`. The path must resolve
within the root filesystem. On Debian, the `systemd-boot-efi` package installs
it.

Supply the exported `stub` to `core/uki` with a kernel, initrd, command line,
and OS identification file.

## Example

For example, select an ARM64 stub from Rugix Bakery:

```toml
uses = "core/efi-stub"
parameters.architecture = "arm64"
```

Save the invocation as `build-rule.toml` and run
`./run-bakery bake rule build-rule.toml build/result`.
