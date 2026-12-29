//! Source archives of Debian systems.
//!
//! [`execute`] collects the exact sources of all packages in the dpkg database of a root
//! filesystem. It fails instead of producing an incomplete archive.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use reportify::{bail, ResultExt};
use serde::Deserialize;
use tracing::{info, warn};

use crate::config::sources::{
    ExemptSource, IncludedSource, InstalledPackage, Source, SourceContent, SourceFile, SourceId,
    SourceKind, SourceManifest, SourcesConfig,
};
use crate::BakeryResult;

use self::components::Component;
use self::download::{Downloader, RemoteFile};
use self::packages::PackageSources;
use super::parameters;

mod components;
mod control;
mod download;
mod packages;

/// Execute the `debian-sources` rule.
pub fn execute() -> BakeryResult<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Parameters {
        bakery_components: String,
    }
    let p: Parameters = parameters()?;
    let rootfs = Path::new("/run/rugix/bakery/work/inputs/rootfs");
    let config: SourcesConfig =
        crate::config::load_config_or_json(Path::new("/run/rugix/bakery/work/inputs/config"))?;
    let exemptions = config.exemptions.unwrap_or_default();
    let components = p
        .bakery_components
        .split_whitespace()
        .map(str::parse)
        .collect::<BakeryResult<Vec<Component>>>()?;

    let installed = packages::installed(rootfs)?;
    let required: BTreeSet<SourceId> = installed
        .iter()
        .flat_map(|package| package.sources.iter().cloned())
        .collect();
    for name in exemptions.keys() {
        if !required.iter().any(|id| id.name == *name)
            && !components
                .iter()
                .any(|component| component.name() == name.as_str())
        {
            warn!("exemption {name:?} does not match any source of the system");
        }
    }

    let workspace = tempfile::tempdir_in("/run/rugix/bakery/work/outputs")
        .whatever("unable to create source workspace")?;
    let tree = workspace.path().join("tree");
    fs::create_dir(&tree).whatever("unable to create source tree")?;
    let downloader = Downloader::new()?;
    let (exempt, required): (Vec<_>, Vec<_>) = required
        .into_iter()
        .partition(|id| exemptions.contains_key(&id.name));
    let package_sources = PackageSources::load(
        rootfs,
        &workspace.path().join("apt"),
        &required,
        &downloader,
    )?;

    let mut contents = BTreeMap::new();
    for id in exempt {
        let content = exempt_content(&exemptions[&id.name]);
        contents.insert(id, content);
    }
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for id in required {
        match package_sources.find(&id)? {
            Some(files) => found.push((id, files, None)),
            None => missing.push(describe_missing(&id, &installed)),
        }
    }
    for component in components {
        let id = component.id()?;
        if let Some(reason) = exemptions.get(component.name()) {
            contents.insert(id, exempt_content(reason));
        } else if let Some(source) = component.source()? {
            found.push((id, vec![source], Some(component)));
        } else {
            missing.push(format!("{} (added by Rugix Bakery)", component.name()));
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
    for (index, (id, files, component)) in found.into_iter().enumerate() {
        info!("[{}/{total}] {} {}", index + 1, id.name, id.version);
        let mut files = add_files(&downloader, &tree, &id, &files)?;
        if let Some(component) = component {
            files.extend(component.copy_build_files(&tree, &source_directory(&id))?);
        }
        let files = files.into();
        contents.insert(id, SourceContent::Included(IncludedSource { files }));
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

/// Download the files of a source into its directory in the source tree.
fn add_files(
    downloader: &Downloader,
    tree: &Path,
    id: &SourceId,
    files: &[RemoteFile],
) -> BakeryResult<Vec<SourceFile>> {
    let directory = source_directory(id);
    fs::create_dir_all(tree.join(&directory)).whatever("unable to create source directory")?;
    files
        .iter()
        .map(|file| {
            let path = format!("{directory}/{}", file.name);
            let size = downloader.fetch(file, &tree.join(&path))?;
            Ok(SourceFile {
                path: path.into(),
                url: Some(file.url.as_str().into()),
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
    };
    format!("{kind}/{}/{}", id.name, id.version.replace(':', "%3a"))
}

fn exempt_content(reason: &str) -> SourceContent {
    SourceContent::Exempt(ExemptSource {
        reason: reason.into(),
    })
}

/// Name a missing source and the packages that require it.
fn describe_missing(id: &SourceId, installed: &[InstalledPackage]) -> String {
    let dependents: Vec<_> = installed
        .iter()
        .filter(|package| package.sources.contains(id))
        .map(|package| package.name.as_str())
        .collect();
    format!("{} {} (for {})", id.name, id.version, dependents.join(", "))
}
