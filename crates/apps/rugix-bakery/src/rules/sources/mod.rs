//! Source archives of Debian systems.
//!
//! [`execute`] collects the exact sources of all packages in the dpkg database of a root
//! filesystem. It fails instead of producing an incomplete archive.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::{io, iter};

use reportify::{bail, whatever, ResultExt};
use serde::Deserialize;
use tracing::{info, warn};

use crate::config::sources::{
    ExemptSource, IncludedSource, InstalledPackage, Source, SourceContent, SourceFile, SourceId,
    SourceKind, SourceManifest, SourcesConfig,
};
use crate::BakeryResult;

use self::components::{Component, Origin};
use self::download::{public_url, Downloader, RemoteFile};
use self::packages::PackageSources;
use super::parameters;

mod components;
pub(crate) mod control;
mod declared;
mod download;
pub(crate) mod packages;

pub fn boot_components() -> BakeryResult<BTreeMap<SourceId, Component>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Parameters {
        bakery_components: String,
    }
    let p: Parameters = parameters()?;
    p.bakery_components
        .split_whitespace()
        .map(|name| {
            let component: Component = name.parse()?;
            Ok((component.id()?, component))
        })
        .collect::<BakeryResult<BTreeMap<_, _>>>()
}

/// Execute the `debian-sources` rule.
pub fn execute() -> BakeryResult<()> {
    let rootfs = Path::new("/run/rugix/bakery/work/inputs/rootfs");
    let config: SourcesConfig =
        crate::config::load_config_or_json(Path::new("/run/rugix/bakery/work/inputs/config"))?;
    let components = boot_components()?;
    let records = Path::new("/run/rugix/bakery/work/inputs/records");
    let installed = packages::installed(rootfs)?;
    let declarations = declared::sources(records, &installed)?;
    let mut required: BTreeSet<SourceId> = installed
        .iter()
        .flat_map(|package| package.sources.iter().cloned())
        .chain(components.keys().cloned())
        .chain(declarations.keys().cloned())
        .collect();
    let mut contents = BTreeMap::new();
    for reviewed in config.reviewed.into_iter().flatten() {
        let id = SourceId::new(reviewed.kind, reviewed.name, reviewed.version);
        if reviewed.reason.trim().is_empty() {
            bail!("missing reason for exemption {id:?}");
        }
        if required.remove(&id) {
            contents.insert(
                id,
                SourceContent::Exempt(ExemptSource {
                    reason: reviewed.reason,
                    versioned: Some(true),
                }),
            );
        } else {
            warn!("exemption does not match a required source: {id:?}");
        }
    }
    let exemptions = config.exemptions.into_iter().flat_map(|exemptions| {
        [
            (SourceKind::Debian, exemptions.debian),
            (SourceKind::Bakery, exemptions.bakery),
            (SourceKind::Declared, exemptions.declared),
        ]
    });
    for (kind, reasons) in exemptions {
        for (name, reason) in reasons.into_iter().flatten() {
            if reason.trim().is_empty() {
                bail!("missing reason for exemption {name}");
            }
            let exempt: Vec<_> = required
                .extract_if(.., |id| id.kind == kind && id.name == name)
                .collect();
            if exempt.is_empty() {
                warn!("exemption {name:?} does not match any source of the system");
            }
            for id in exempt {
                let reason = reason.clone();
                contents.insert(
                    id,
                    SourceContent::Exempt(ExemptSource {
                        reason,
                        versioned: None,
                    }),
                );
            }
        }
    }

    let declared: Vec<_> = required
        .extract_if(.., |id| id.kind == SourceKind::Declared)
        .collect();
    let origins = required
        .iter()
        .map(|id| {
            let origin = match components.get(id) {
                Some(component) => component.origin()?,
                None => Some(Origin::Package(id.clone())),
            };
            Ok((id, origin))
        })
        .collect::<BakeryResult<Vec<_>>>()?;
    let packages = origins
        .iter()
        .filter_map(|(_, origin)| match origin {
            Some(Origin::Package(package)) => Some(package.clone()),
            _ => None,
        })
        .collect();

    let workspace = tempfile::tempdir_in("/run/rugix/bakery/work/outputs")
        .whatever("unable to create source workspace")?;
    let tree = workspace.path().join("tree");
    fs::create_dir(&tree).whatever("unable to create source tree")?;
    let downloader = Downloader::new()?;
    let package_sources = PackageSources::load(
        rootfs,
        &workspace.path().join("apt"),
        &packages,
        &downloader,
    )?;

    let mut found = Vec::new();
    let mut missing = Vec::new();
    for (id, origin) in &origins {
        let mut candidates = match origin {
            Some(Origin::Package(package)) => package_sources.search(package),
            Some(Origin::File(file)) => Box::new(iter::once(Ok(vec![file.clone()]))),
            None => Box::new(iter::empty()),
        }
        .peekable();
        match candidates.next_if(Result::is_err) {
            Some(Err(error)) => return Err(error),
            _ if candidates.peek().is_some() => found.push((*id, origin, candidates)),
            _ => missing.push(describe_source(id, &installed)),
        }
    }
    if !missing.is_empty() {
        bail!(
            "unable to find the sources of:\n  {}\n\
            Add an APT source that provides them or exempt them with a reason.",
            missing.join("\n  ")
        );
    }

    let total = found.len();
    for (index, (id, origin, candidates)) in found.into_iter().enumerate() {
        info!("[{}/{total}] {} {}", index + 1, id.name, id.version);
        let mut downloaded = None;
        for files in candidates {
            match download(&downloader, origin, files?) {
                Ok(files) => {
                    downloaded = Some(files);
                    break;
                }
                Err(error) => warn!(?error, "unable to use a location of {}", id.name),
            }
        }
        let Some(downloaded) = downloaded else {
            bail!(
                "unable to download the source of {}",
                describe_source(id, &installed)
            );
        };
        let mut files = add_files(&tree, id, &downloaded)?;
        if let Some(component) = components.get(id) {
            files.extend(component.copy_build_files(&tree, &source_directory(id))?);
        }
        let files = files.into();
        contents.insert(
            id.clone(),
            SourceContent::Included(IncludedSource { files }),
        );
    }

    for id in declared {
        let files = declared::include(&tree, &id, &declarations[&id], &downloader)?;
        contents.insert(
            id,
            SourceContent::Included(IncludedSource::new(files.into())),
        );
    }

    let manifest = SourceManifest {
        packages: installed.into(),
        sources: contents
            .into_iter()
            .map(|(id, content)| Source { id, content })
            .collect(),
    };
    fs::write(
        tree.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).whatever("unable to encode source manifest")?,
    )
    .whatever("unable to write source manifest")?;
    crate::oven::archive::create(
        &tree,
        Path::new("/run/rugix/bakery/work/outputs/sources.tar"),
        Some(super::source_date_epoch()? as i64),
    )
}

/// Download the verified files of a source to the cache.
fn download(
    downloader: &Downloader,
    origin: &Option<Origin>,
    files: Vec<RemoteFile>,
) -> BakeryResult<Vec<(RemoteFile, PathBuf)>> {
    let paths = files
        .iter()
        .map(|file| downloader.fetch(file))
        .collect::<BakeryResult<Vec<_>>>()?;
    if let Some(Origin::Package(id)) = origin {
        let index = files
            .iter()
            .position(|file| file.name.ends_with(".dsc"))
            .ok_or_else(|| whatever!("source package has no description"))?;
        let dsc = fs::read(&paths[index]).whatever("unable to read source package description")?;
        packages::check_complete(id, &files, &dsc)?;
    }
    Ok(files.into_iter().zip(paths).collect())
}

/// Copy the files of a source into its directory in the source tree.
fn add_files(
    tree: &Path,
    id: &SourceId,
    files: &[(RemoteFile, PathBuf)],
) -> BakeryResult<Vec<SourceFile>> {
    let directory = source_directory(id);
    fs::create_dir_all(tree.join(&directory)).whatever("unable to create source directory")?;
    files
        .iter()
        .map(|(file, cached)| {
            let path = format!("{directory}/{}", file.name);
            let mut source = File::open(cached).whatever("unable to open source file")?;
            let mut target =
                File::create_new(tree.join(&path)).whatever("unable to create source file")?;
            let size = io::copy(&mut source, &mut target).whatever("unable to copy source file")?;
            Ok(SourceFile {
                path: path.into(),
                url: Some(public_url(&file.url).into()),
                size,
                sha256: file.sha256.as_str().into(),
            })
        })
        .collect()
}

/// Directory of a source in the archive.
///
/// Different vendors may use the same file name for different contents, so every version
/// has its own directory. Like in the names of Debian packages, `%3a` replaces the colon
/// after an epoch.
fn source_directory(id: &SourceId) -> String {
    let kind = match id.kind {
        SourceKind::Debian => "debian",
        SourceKind::Bakery => "bakery",
        SourceKind::Declared => "declared",
    };
    format!("{kind}/{}/{}", id.name, id.version.replace(':', "%3a"))
}

/// Name a source and the packages that require it.
fn describe_source(id: &SourceId, installed: &[InstalledPackage]) -> String {
    if id.kind == SourceKind::Bakery {
        return format!("{} (added by Rugix Bakery)", id.name);
    }
    let dependents: Vec<_> = installed
        .iter()
        .filter(|package| package.sources.contains(id))
        .map(|package| package.name.as_str())
        .collect();
    format!("{} {} (for {})", id.name, id.version, dependents.join(", "))
}
