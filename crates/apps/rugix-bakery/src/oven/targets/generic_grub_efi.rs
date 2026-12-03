use std::path::Path;

use reportify::{bail, ResultExt};

use rugix_common::boot::grub::grub_write_defaults;

use crate::config::systems::Architecture;
use crate::{paths, BakeryResult};

pub fn initialize_grub<'cx>(architecture: Architecture, config_dir: &Path) -> BakeryResult<()> {
    std::fs::create_dir_all(config_dir.join("EFI/BOOT"))
        .whatever("unable to create EFI boot directory")?;
    std::fs::create_dir_all(config_dir.join("rugpi"))
        .whatever("unable to create boot directory")?;
    std::fs::copy(
        &paths::boot_dir().join("grub/cfg/first.grub.cfg"),
        &config_dir.join("rugpi/grub.cfg"),
    )
    .whatever("unable to copy first stage boot script")?;
    grub_write_defaults(config_dir).whatever("unable to write Grub default environment")?;
    match architecture {
        Architecture::Arm64 => {
            std::fs::copy(
                &paths::boot_dir().join("grub/bin/BOOTAA64.efi"),
                &config_dir.join("EFI/BOOT/BOOTAA64.efi"),
            )
            .whatever("unable to copy Grub binary")?;
        }
        Architecture::Amd64 => {
            std::fs::copy(
                &paths::boot_dir().join("grub/bin/BOOTX64.efi"),
                &config_dir.join("EFI/BOOT/BOOTX64.efi"),
            )
            .whatever("unable to copy Grub binary")?;
        }
        _ => {
            bail!(
                "no Grub support for architecture `{}`",
                architecture.as_str()
            );
        }
    }
    Ok(())
}
