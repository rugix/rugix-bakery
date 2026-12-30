use std::path::Path;

use reportify::ResultExt;

use crate::utils::fs::copy_recursive;
use rugix_boot::uboot::UBootEnv;

use crate::{paths, BakeryResult};

pub fn initialize_uboot(config_dir: &Path) -> BakeryResult<()> {
    copy_recursive(paths::pi_firmware_dir(), &config_dir)
        .whatever("unable to copy RPi firmware")?;
    std::fs::write(config_dir.join("cmdline.txt"), "").whatever("unable to write `cmdline.txt`")?;

    let mut env = UBootEnv::new();
    env.set("bootpart", "2");
    env.save(config_dir.join("bootpart.default.env"))
        .whatever("unable to create default U-Boot environment")?;

    let mut env = UBootEnv::new();
    env.set("boot_spare", "0");
    env.save(config_dir.join("boot_spare.disabled.env"))
        .whatever("unable to write U-Boot environment")?;
    env.save(config_dir.join("boot_spare.env"))
        .whatever("unable to write U-Boot environment")?;

    let mut env = UBootEnv::new();
    env.set("boot_spare", "1");
    env.save(config_dir.join("boot_spare.enabled.env"))
        .whatever("unable to write U-Boot environment")?;

    Ok(())
}
