//! Disk geometry, boot-flow preparation, and assembly for system pipelines.

use std::fs::{self, File};
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use reportify::{bail, ResultExt};
use rugix_disk::{DiskId, PartitionTable};
use serde::Deserialize;

use crate::config::images::ImageLayout;
use crate::config::systems::Target;
use crate::oven::targets::generic_grub_efi::initialize_grub;
use crate::oven::targets::rpi_tryboot::initialize_tryboot;
use crate::oven::targets::rpi_uboot::initialize_uboot;
use crate::utils::fs::copy_recursive;
use crate::BakeryResult;

use super::{command, copy_tree, parameters, run};

/// Create an unpopulated disk with resolved geometry and raw firmware regions.
pub fn image_layout() -> BakeryResult<()> {
    #[derive(Deserialize)]
    struct Parameters {
        size: u64,
    }
    let p: Parameters = parameters()?;
    let layout: ImageLayout =
        crate::config::load_config_or_json(Path::new("/run/rugix/bakery/work/inputs/layout"))?;
    let mut table = super::layout::compute_partition_table(
        &layout,
        Path::new("/run/rugix/bakery/work/inputs/roots"),
        Path::new("/run/rugix/bakery/work/inputs/layer"),
    )?;
    if p.size != 0 {
        if p.size % 512 != 0 || p.size < table.size().get() {
            bail!("configured image size is too small or not block-aligned");
        }
        table.disk_size = byte_calc::NumBlocks::new(p.size / 512);
        table.validate().whatever("invalid explicit disk size")?;
    }
    let image = Path::new("/run/rugix/bakery/work/outputs/layout.img");
    File::create(image)
        .whatever("unable to create disk skeleton")?
        .set_len(table.size().get())
        .whatever("unable to size disk skeleton")?;
    table
        .write(image)
        .whatever("unable to write partition table")?;
    if let Some(blobs) = &layout.raw_blobs {
        super::layout::write_raw_blobs(
            blobs,
            Path::new("/run/rugix/bakery/work/inputs/layer"),
            image,
        )?;
    }
    Ok(())
}

/// Install boot files before computing their filesystem capacity.
pub fn initialize_boot() -> BakeryResult<()> {
    #[derive(Deserialize)]
    struct Parameters {
        target: Target,
    }
    let p: Parameters = parameters()?;
    let boot = Path::new("/run/rugix/bakery/work/outputs/boot");
    let config = Path::new("/run/rugix/bakery/work/outputs/config");
    copy_tree(Path::new("/run/rugix/bakery/work/inputs/boot"), boot)?;
    copy_tree(Path::new("/run/rugix/bakery/work/inputs/config"), config)?;
    match p.target {
        Target::RpiTryboot => initialize_tryboot(config)?,
        Target::RpiUboot => {
            initialize_uboot(config)?;
            install_bootloader(config)?;
        }
        Target::GenericGrubEfi => {
            initialize_grub(config)?;
            install_bootloader(config)?;
        }
        Target::Bsp | Target::Unknown => {}
    }
    if !matches!(p.target, Target::Bsp | Target::Unknown) {
        fs::create_dir_all(config.join(".rugix"))
            .whatever("unable to create bootstrap directory")?;
        File::create(config.join(".rugix/bootstrap"))
            .whatever("unable to create bootstrap marker")?;
    }
    clamp_tree(boot, super::source_date_epoch()?)?;
    clamp_tree(config, super::source_date_epoch()?)
}

/// Patch an initialized boot tree with its resolved root partition reference.
pub fn prepare_boot() -> BakeryResult<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Parameters {
        target: Target,
    }
    let p: Parameters = parameters()?;
    let boot = Path::new("/run/rugix/bakery/work/outputs/boot");
    copy_tree(Path::new("/run/rugix/bakery/work/inputs/boot"), boot)?;
    let table = PartitionTable::read("/run/rugix/bakery/work/inputs/image")
        .whatever("unable to read boot partition table")?;
    if matches!(
        p.target,
        Target::RpiTryboot | Target::RpiUboot | Target::GenericGrubEfi
    ) {
        let number = if table.is_mbr() { 5 } else { 4 };
        let root = table
            .partitions
            .iter()
            .find(|partition| partition.number == number)
            .ok_or_else(|| reportify::whatever!("boot flow requires root partition {number}"))?;
        let partuuid = match table.disk_id {
            DiskId::Mbr(id) => format!("{:08X}-{number:02}", id.into_raw()),
            DiskId::Gpt(_) => root
                .gpt_id
                .ok_or_else(|| reportify::whatever!("missing root partition GUID"))?
                .to_hex_str(rugix_disk::gpt::Case::Lower)
                .to_string(),
            _ => bail!("unsupported partition table"),
        };
        if matches!(p.target, Target::GenericGrubEfi) {
            rugix_boot::grub::patch_boot_env(boot, format!("PARTUUID={partuuid}"), true)
                .whatever("unable to patch Grub boot environment")?;
        } else {
            rugix_boot::rpi::patch_boot(boot, format!("PARTUUID={partuuid}"), true)
                .whatever("unable to patch Raspberry Pi boot configuration")?;
        }
    }
    clamp_tree(boot, super::source_date_epoch()?)
}

/// Populate a disk skeleton from numbered filesystem artifacts without loop devices.
pub fn assemble_disk() -> BakeryResult<()> {
    let source = Path::new("/run/rugix/bakery/work/inputs/image");
    let target = Path::new("/run/rugix/bakery/work/outputs/system.img");
    run(command("cp")
        .args(["--reflink=auto", "--sparse=always", "--"])
        .arg(source)
        .arg(target))?;
    let table = PartitionTable::read(source).whatever("unable to read disk skeleton")?;
    let mut disk = File::options()
        .write(true)
        .open(target)
        .whatever("unable to open disk image")?;
    for entry in fs::read_dir("/run/rugix/bakery/work/inputs/partitions")
        .whatever("unable to read partition images")?
    {
        let entry = entry.whatever("unable to read partition image")?;
        let number: u8 = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
            .ok_or_else(|| reportify::whatever!("invalid partition image name"))?;
        let partition = table
            .partitions
            .iter()
            .find(|partition| partition.number == number)
            .ok_or_else(|| reportify::whatever!("unknown partition image {number}"))?;
        if partition.ty.is_extended() {
            bail!("cannot populate an extended partition container");
        }
        let mut image = File::open(entry.path()).whatever("unable to open filesystem image")?;
        if image
            .metadata()
            .whatever("unable to inspect filesystem image")?
            .len()
            > table.blocks_to_bytes(partition.size).get()
        {
            bail!("filesystem exceeds partition {number}");
        }
        disk.seek(SeekFrom::Start(
            table.blocks_to_bytes(partition.start).get(),
        ))
        .whatever("unable to seek to partition")?;
        std::io::copy(&mut image, &mut disk).whatever("unable to populate disk partition")?;
    }
    Ok(())
}

pub fn archive_tree() -> BakeryResult<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Parameters {
        clamp_mtime: String,
    }
    let p: Parameters = parameters()?;
    let epoch = if p.clamp_mtime.is_empty() {
        super::source_date_epoch()? as i64
    } else {
        p.clamp_mtime
            .parse::<jiff::Timestamp>()
            .whatever("invalid clamp-mtime timestamp")?
            .as_second()
    };
    crate::oven::archive::create(
        Path::new("/run/rugix/bakery/work/inputs/tree"),
        Path::new("/run/rugix/bakery/work/outputs/tree.tar"),
        Some(epoch),
    )
}

/// Copy the files of the `bootloader` input into the configuration tree.
fn install_bootloader(config: &Path) -> BakeryResult<()> {
    let bootloader = Path::new("/run/rugix/bakery/work/inputs/bootloader");
    let mut files = fs::read_dir(bootloader).whatever("unable to read bootloader files")?;
    if files.next().is_none() {
        bail!("the boot target requires a bootloader input");
    }
    copy_recursive(bootloader, config).whatever("unable to copy bootloader files")
}

/// Generated boot metadata must have stable identities before downstream caching.
fn clamp_tree(root: &Path, epoch: u64) -> BakeryResult<()> {
    let timestamp = UNIX_EPOCH
        .checked_add(Duration::from_secs(epoch))
        .ok_or_else(|| reportify::whatever!("source date is out of range"))?;
    let mut pending: Vec<PathBuf> = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = fs::symlink_metadata(&path).whatever("unable to inspect boot artifact")?;
        if metadata.is_dir() {
            for entry in fs::read_dir(&path).whatever("unable to read boot artifact")? {
                pending.push(entry.whatever("unable to read boot entry")?.path());
            }
        }
        if metadata
            .modified()
            .whatever("unable to inspect boot timestamp")?
            > timestamp
        {
            run(command("touch")
                .args(["--no-dereference", "--date"])
                .arg(format!("@{epoch}"))
                .arg("--")
                .arg(path))?;
        }
    }
    Ok(())
}
