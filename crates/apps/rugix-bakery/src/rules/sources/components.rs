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

/// A component that is not part of any Debian package.
#[derive(Clone, Copy)]
pub enum Component {
    Grub,
    UBoot,
    /// Firmware and device trees from Raspberry Pi's firmware repository.
    RaspberryPiFirmware,
}

impl FromStr for Component {
    type Err = Report<BakeryError>;

    fn from_str(name: &str) -> BakeryResult<Self> {
        [Self::Grub, Self::UBoot, Self::RaspberryPiFirmware]
            .into_iter()
            .find(|component| component.name() == name)
            .ok_or_else(|| whatever!("unknown component {name:?}"))
    }
}

impl Component {
    pub fn name(self) -> &'static str {
        match self {
            Self::Grub => "grub",
            Self::UBoot => "u-boot",
            Self::RaspberryPiFirmware => "raspberrypi-firmware",
        }
    }

    pub fn id(self) -> BakeryResult<SourceId> {
        let version = match self.upstream()? {
            Some(upstream) => upstream.version,
            None => "stable".to_owned(),
        };
        Ok(SourceId {
            kind: SourceKind::Bakery,
            name: self.name().into(),
            version: version.into(),
        })
    }

    /// Upstream source, unless Rugix Bakery does not know the source of the component.
    pub fn source(self) -> BakeryResult<Option<RemoteFile>> {
        Ok(self.upstream()?.map(|upstream| upstream.file))
    }

    /// Add the configuration and scripts that build the component from its source.
    pub fn copy_build_files(self, tree: &Path, directory: &str) -> BakeryResult<Vec<SourceFile>> {
        let Some(source) = self.build_directory() else {
            return Ok(Vec::new());
        };
        let directory = format!("{directory}/build");
        let target = tree.join(&directory);
        copy_recursive(source, &target)?;
        fs::remove_dir_all(target.join("bin")).whatever("unable to remove built binaries")?;
        let mut files = Vec::new();
        let mut pending = vec![target];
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

    fn build_directory(self) -> Option<PathBuf> {
        match self {
            Self::Grub => Some(paths::boot_dir().join("grub")),
            Self::UBoot => Some(paths::boot_dir().join("u-boot")),
            Self::RaspberryPiFirmware => None,
        }
    }

    /// Read the upstream release that the build scripts of the component use.
    fn upstream(self) -> BakeryResult<Option<Upstream>> {
        let Some(directory) = self.build_directory() else {
            return Ok(None);
        };
        let content = fs::read_to_string(directory.join("source.txt"))
            .whatever("unable to read upstream source of component")?;
        let [version, sha256, url] = content.split_whitespace().collect::<Vec<_>>()[..] else {
            bail!("invalid upstream source of component {:?}", self.name());
        };
        let extension = if url.ends_with(".zip") {
            "zip"
        } else {
            "tar.gz"
        };
        Ok(Some(Upstream {
            version: version.to_owned(),
            file: RemoteFile::with_url(
                &format!("{}-{version}.{extension}", self.name()),
                url.parse::<Url>().whatever("invalid upstream source URL")?,
                sha256,
            )?,
        }))
    }
}

struct Upstream {
    version: String,
    file: RemoteFile,
}
