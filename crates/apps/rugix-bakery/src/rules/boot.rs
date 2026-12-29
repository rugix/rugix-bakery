//! EFI artifacts, initrds, and deterministic signatures.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use std::os::unix::fs::PermissionsExt;

use reportify::{bail, ResultExt};
use rugix_fs::mount::Mounted;
use serde::Deserialize;

use super::{check_rsa_key, command, copy_tree, epoch_command, parameters, run, signing_time};
use crate::config::systems::Architecture;
use crate::utils::fs::copy_recursive;
use crate::{paths, BakeryResult};

/// Directory of systemd's EFI executables, both in Bakery and in root filesystems.
const SYSTEMD_EFI_DIR: &str = "usr/lib/systemd/boot/efi";

/// Origin of the executables selected by `core/systemd-boot`, `core/efi-stub`, and
/// `core/grub-efi`.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum EfiSource {
    Bakery,
    Rootfs,
}

#[derive(Deserialize)]
struct EfiParameters {
    architecture: Architecture,
    source: EfiSource,
}

pub fn select_efi(name: &str) -> BakeryResult<()> {
    let p: EfiParameters = parameters()?;
    let suffix = match p.architecture {
        Architecture::Amd64 => "x64",
        Architecture::Arm64 => "aa64",
        _ => bail!("unsupported EFI architecture {:?}", p.architecture),
    };
    let (source, destination) = if name == "efi-stub" {
        (format!("linux{suffix}.efi.stub"), "stub.efi")
    } else {
        (format!("systemd-boot{suffix}.efi"), "systemd-boot.efi")
    };
    let file = Path::new(SYSTEMD_EFI_DIR).join(source);
    let path = match p.source {
        EfiSource::Bakery => Path::new("/").join(file),
        EfiSource::Rootfs => rootfs_file(Path::new("/run/rugix/bakery/work/inputs/rootfs"), &file)?,
    };
    fs::copy(
        path,
        Path::new("/run/rugix/bakery/work/outputs").join(destination),
    )
    .whatever("unable to copy EFI executable")?;
    Ok(())
}

/// Select the GRUB image of Rugix Bakery or assemble one with the GRUB of a root
/// filesystem.
pub fn grub_efi() -> BakeryResult<()> {
    let p: EfiParameters = parameters()?;
    if !matches!(p.architecture, Architecture::Amd64 | Architecture::Arm64) {
        bail!("unsupported EFI architecture {:?}", p.architecture);
    }
    let architecture = p.architecture.as_str();
    let output = Path::new("/run/rugix/bakery/work/outputs/grub.efi");
    match p.source {
        EfiSource::Bakery => {
            let image = paths::boot_dir().join(format!("grub/{architecture}.efi"));
            fs::copy(image, output).whatever("unable to copy GRUB image")?;
        }
        EfiSource::Rootfs => {
            let rootfs = Path::new("/run/rugix/bakery/work/inputs/rootfs");
            let workspace = tempfile::tempdir_in("/run/rugix/bakery/work/outputs")
                .whatever("unable to create GRUB workspace")?;
            copy_recursive("/run/rugix/bakery/work/rule", workspace.path())
                .whatever("unable to copy GRUB build files")?;
            let _mounted = Mounted::bind(workspace.path(), rootfs_file(rootfs, Path::new("tmp"))?)
                .whatever("unable to mount GRUB workspace")?;
            run(command("chroot").arg(rootfs).args([
                "bash",
                "/tmp/build.sh",
                architecture,
                "/tmp/grub.efi",
            ]))?;
            fs::copy(workspace.path().join("grub.efi"), output)
                .whatever("unable to copy GRUB image")?;
        }
    }
    Ok(())
}

pub fn initrd() -> BakeryResult<()> {
    let version = fs::read_to_string("/run/rugix/bakery/work/inputs/kernel-version")
        .whatever("unable to read kernel version")?;
    let version = version.trim();
    if version.is_empty()
        || version.contains('/')
        || version.starts_with('-')
        || version.chars().any(char::is_whitespace)
    {
        bail!("expected one explicit kernel version");
    }
    copy_tree(
        Path::new("/run/rugix/bakery/work/inputs/rootfs"),
        Path::new("/run/rugix/bakery/work/outputs/.rootfs"),
    )?;
    run(epoch_command("chroot", super::source_date_epoch()?)?.args([
        "/run/rugix/bakery/work/outputs/.rootfs",
        "mkinitramfs",
        "-o",
        "/tmp/rugix-initrd",
        version,
    ]))?;
    fs::copy(
        "/run/rugix/bakery/work/outputs/.rootfs/tmp/rugix-initrd",
        "/run/rugix/bakery/work/outputs/initrd",
    )
    .whatever("unable to copy initrd")?;
    fs::remove_dir_all("/run/rugix/bakery/work/outputs/.rootfs")
        .whatever("unable to remove initrd workspace")
}

pub fn uki() -> BakeryResult<()> {
    run(command("ukify").args([
        "build",
        "--config=/dev/null",
        "--stub=/run/rugix/bakery/work/inputs/stub",
        "--linux=/run/rugix/bakery/work/inputs/kernel",
        "--initrd=/run/rugix/bakery/work/inputs/initrd",
        "--cmdline=@/run/rugix/bakery/work/inputs/cmdline",
        "--os-release=@/run/rugix/bakery/work/inputs/os-release",
        "--output=/run/rugix/bakery/work/outputs/boot.efi",
    ]))
}

pub fn sign_efi() -> BakeryResult<()> {
    let p = signing_time()?;
    check_rsa_key()?;
    run(command("osslsigncode")
        .args([
            "sign",
            "-h",
            "sha256",
            "-certs",
            "/run/rugix/bakery/work/inputs/certificate",
            "-key",
            "/run/rugix/bakery/work/secrets/key",
            "-time",
        ])
        .arg(p.to_string())
        .args([
            "-in",
            "/run/rugix/bakery/work/inputs/image",
            "-out",
            "/run/rugix/bakery/work/outputs/signed.efi",
        ]))?;
    run(command("sbverify").args([
        "--cert",
        "/run/rugix/bakery/work/inputs/certificate",
        "/run/rugix/bakery/work/outputs/signed.efi",
    ]))
}

/// Verify an EFI signature independently of the signer that produced it.
///
/// The signature is moved from the signer's output onto the unsigned image that the
/// graph built, so the exported image is that image with the returned signature.
/// Verification fails if the signature covers a different Authenticode digest.
pub fn verify_efi() -> BakeryResult<()> {
    let signature = Path::new("/run/rugix/bakery/work/outputs/.signature");
    let image = Path::new("/run/rugix/bakery/work/outputs/signed.efi");
    run(command("sbattach")
        .arg("--detach")
        .arg(signature)
        .arg("/run/rugix/bakery/work/inputs/signed"))?;
    fs::copy("/run/rugix/bakery/work/inputs/image", image)
        .whatever("unable to copy unsigned EFI image")?;
    fs::set_permissions(image, fs::Permissions::from_mode(0o644))
        .whatever("unable to make EFI image writable")?;
    run(command("sbattach")
        .arg("--attach")
        .arg(signature)
        .arg(image)
        .stdout(Stdio::null()))?;
    fs::remove_file(signature).whatever("unable to remove detached signature")?;
    run(command("sbverify")
        .args(["--cert", "/run/rugix/bakery/work/inputs/certificate"])
        .arg(image))
}

/// Resolve a file of a root filesystem without leaving it.
///
/// Resolving an absolute symlink on the builder would silently select Bakery's own file.
fn rootfs_file(root: &Path, file: &Path) -> BakeryResult<PathBuf> {
    let root = fs::canonicalize(root).whatever("unable to resolve root filesystem")?;
    let path = fs::canonicalize(root.join(file))
        .whatever_with(|_| format!("root filesystem does not contain /{}", file.display()))?;
    if !path.starts_with(&root) {
        bail!("/{} resolves outside the root filesystem", file.display());
    }
    Ok(path)
}
