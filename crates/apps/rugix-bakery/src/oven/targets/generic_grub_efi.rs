use std::path::Path;

use reportify::ResultExt;

use rugix_boot::grub::write_defaults;

use crate::{paths, BakeryResult};

pub fn initialize_grub(config_dir: &Path) -> BakeryResult<()> {
    std::fs::create_dir_all(config_dir.join("rugpi"))
        .whatever("unable to create boot directory")?;
    std::fs::copy(
        &paths::boot_dir().join("grub/first.grub.cfg"),
        &config_dir.join("rugpi/grub.cfg"),
    )
    .whatever("unable to copy first stage boot script")?;
    write_defaults(config_dir).whatever("unable to write Grub default environment")
}
