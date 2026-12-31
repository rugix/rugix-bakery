//! Sources of components that Rugix Bakery adds to systems outside of dpkg.

use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use reportify::{bail, whatever, Report, ResultExt};
use url::Url;

use crate::config::sources::{SourceFile, SourceId, SourceKind};
use crate::utils::fs::copy_recursive;
use crate::{paths, BakeryError, BakeryResult};

use super::download::RemoteFile;

/// Tooling environment of `core/rpi-u-boot` in the core repository.
const UBOOT_ENV: &str = "envs/u-boot";

/// A component that is not part of any Debian package.
#[derive(Clone, Copy)]
pub enum Component {
    Grub,
    SystemdBoot,
    EfiStub,
    UBoot,
    /// Firmware and device trees from Raspberry Pi's firmware repository.
    RaspberryPiFirmware,
}

impl FromStr for Component {
    type Err = Report<BakeryError>;

    fn from_str(name: &str) -> BakeryResult<Self> {
        [
            Self::Grub,
            Self::SystemdBoot,
            Self::EfiStub,
            Self::UBoot,
            Self::RaspberryPiFirmware,
        ]
        .into_iter()
        .find(|component| component.name() == name)
        .ok_or_else(|| whatever!("unknown component {name:?}"))
    }
}

impl Component {
    pub fn name(self) -> &'static str {
        match self {
            Self::Grub => "grub",
            Self::SystemdBoot => "systemd-boot",
            Self::EfiStub => "efi-stub",
            Self::UBoot => "u-boot",
            Self::RaspberryPiFirmware => "raspberrypi-firmware",
        }
    }

    pub fn id(self) -> BakeryResult<SourceId> {
        let version = match self {
            Self::Grub => grub_version()?,
            Self::SystemdBoot | Self::EfiStub => {
                fs::read_to_string("/usr/lib/systemd/boot/efi/version")
                    .whatever("unable to read EFI version")?
                    .trim()
                    .to_owned()
            }
            Self::UBoot => uboot_release()?.0,
            Self::RaspberryPiFirmware => "stable".to_owned(),
        };
        Ok(SourceId {
            kind: SourceKind::Bakery,
            name: self.name().into(),
            version: version.into(),
        })
    }

    /// Origin of the source, unless Rugix Bakery does not know the source of the
    /// component.
    pub fn origin(self) -> BakeryResult<Option<Origin>> {
        Ok(match self {
            Self::Grub => Some(Origin::Package(SourceId {
                kind: SourceKind::Debian,
                name: "grub2".into(),
                version: grub_version()?.into(),
            })),
            Self::SystemdBoot | Self::EfiStub => Some(Origin::Package(SourceId::new(
                SourceKind::Debian,
                "systemd",
                self.id()?.version,
            ))),
            Self::UBoot => Some(Origin::File(uboot_release()?.1)),
            Self::RaspberryPiFirmware => None,
        })
    }

    /// Add the parts of the core repository that build the component from its source.
    pub fn copy_build_files(self, tree: &Path, directory: &str) -> BakeryResult<Vec<SourceFile>> {
        let sources: &[&str] = match self {
            Self::Grub => &["rules/grub-efi"],
            Self::UBoot => &["rules/rpi-u-boot", UBOOT_ENV],
            Self::SystemdBoot | Self::EfiStub | Self::RaspberryPiFirmware => &[],
        };
        let mut pending = Vec::new();
        for source in sources {
            let target = tree.join(directory).join("build").join(source);
            copy_recursive(core_repository().join(source), &target)?;
            pending.push(target);
        }
        let mut files = Vec::new();
        while let Some(path) = pending.pop() {
            if path.is_dir() {
                for entry in fs::read_dir(&path).whatever("unable to read build files")? {
                    pending.push(entry.whatever("unable to read build file")?.path());
                }
                continue;
            }
            let relative = path
                .strip_prefix(tree)
                .expect("build files are in the tree");
            files.push(SourceFile {
                path: relative
                    .to_str()
                    .ok_or_else(|| whatever!("invalid build file name {relative:?}"))?
                    .into(),
                url: None,
                size: path
                    .metadata()
                    .whatever("unable to inspect build file")?
                    .len(),
                sha256: hex::encode(super::super::file_digest(&path)?).into(),
            });
        }
        files.sort_by(|left, right| left.path.cmp(&right.path));
        Ok(files)
    }
}

/// Origin of a source.
pub enum Origin {
    /// A Debian source package.
    Package(SourceId),
    File(RemoteFile),
}

fn core_repository() -> PathBuf {
    paths::repositories_dir().join("core")
}

/// Read the version of the Debian packages that Rugix Bakery's GRUB image comes from.
fn grub_version() -> BakeryResult<String> {
    Ok(fs::read_to_string(paths::boot_dir().join("grub/version"))
        .whatever("unable to read GRUB version")?
        .trim()
        .to_owned())
}

/// Read the version and source of the U-Boot release that `core/rpi-u-boot` builds.
fn uboot_release() -> BakeryResult<(String, RemoteFile)> {
    let content = fs::read_to_string(core_repository().join(UBOOT_ENV).join("source.txt"))
        .whatever("unable to read U-Boot release")?;
    let [version, sha256, url] = content.split_whitespace().collect::<Vec<_>>()[..] else {
        bail!("invalid U-Boot release");
    };
    let file = RemoteFile::with_url(
        &format!("u-boot-{version}.zip"),
        url.parse::<Url>().whatever("invalid U-Boot source URL")?,
        sha256,
    )?;
    Ok((version.to_owned(), file))
}
