## Behavior

Build U-Boot for the Raspberry Pi boot flow of Rugix. Systems for the target
`rpi-uboot` use this rule automatically.

The required `architecture` parameter selects the models that the output supports:

| Architecture | Executables | Models |
| --- | --- | --- |
| `arm64` | `u-boot-arm64.bin` | Raspberry Pi 3, 4, and Zero 2 W |
| `armhf` | `u-boot-armhf-<model>.bin` | Raspberry Pi 1, 2, 3, and Zero W |

The output also contains the `config.txt` that selects the executable for each model
and the boot script `boot.scr`, which starts the second stage of the active boot
partition.

The first build downloads compilers and the source of U-Boot into a tooling
environment. Rugix Bakery caches the environment and the result. The versions of the
compilers and U-Boot are pinned, and the output does not depend on the build time.

For example, a system graph can publish the files with this node:

```toml
[systems.device.rules.u-boot]
uses = "core/rpi-u-boot"
parameters.architecture = "arm64"

[systems.device.outputs]
u-boot = { rule = { node = "u-boot", output = "files" } }
```
