//! Archive only the files explicitly contributed by each component.

use sidex::types::Str;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use reportify::{bail, whatever, ResultExt};
use sha2::{Digest, Sha256};
use url::Url;

use super::download::{Downloader, RemoteFile};
use super::packages::resolve;

use crate::config::sources::{InstalledPackage, SourceFile, SourceId, SourceKind};
use crate::{inputs, BakeryResult};

/// Supplemental declarations contribute only the fields they supply. Keep
/// each file with its own directory, including across cached rule outputs.
#[derive(Default)]
pub struct Materials {
    url: Option<Str>,
    sha256: Option<Str>,
    files: BTreeMap<Str, (Str, PathBuf)>,
}

pub fn sources(
    records: &Path,
    installed: &[InstalledPackage],
) -> BakeryResult<BTreeMap<SourceId, Materials>> {
    let mut sources = BTreeMap::<SourceId, Materials>::new();
    for declaration in crate::rules::inventory::resolve(records, installed)? {
        let entry = &declaration.entry;
        let Some(id) = entry
            .source_ids
            .iter()
            .find(|id| id.kind == SourceKind::Declared)
            .cloned()
        else {
            continue;
        };
        let combined = sources.entry(id.clone()).or_default();
        for (field, new) in [
            (&mut combined.url, &entry.component.source_url),
            (&mut combined.sha256, &entry.component.source_sha256),
        ] {
            if let Some(value) = new {
                if field.as_ref().is_some_and(|previous| previous != value) {
                    bail!(
                        "conflicting source URLs or digests for {} {}",
                        id.name,
                        id.version
                    );
                }
                *field = Some(value.clone());
            }
        }
        for (name, hash) in &entry.materials {
            if let Some((previous, _)) = combined.files.get(name) {
                if previous != hash {
                    bail!("conflicting file {name} for {} {}", id.name, id.version);
                }
            } else {
                combined
                    .files
                    .insert(name.clone(), (hash.clone(), declaration.directory.clone()));
            }
        }
    }
    Ok(sources)
}

pub fn include(
    tree: &Path,
    id: &SourceId,
    materials: &Materials,
    downloader: &Downloader,
) -> BakeryResult<Vec<SourceFile>> {
    let dir = super::source_directory(id);
    fs::create_dir_all(tree.join(&dir)).whatever("unable to create declared source directory")?;
    let mut files = Vec::new();
    if let Some(url) = &materials.url {
        let url: Url = url
            .parse::<Url>()
            .whatever("invalid component source URL")?;
        let name = url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .filter(|name| !name.is_empty())
            .unwrap_or("source.tar");
        if let Some(hash) = &materials.sha256 {
            let file = RemoteFile::with_url(name, url.clone(), hash)?;
            let cached = downloader.fetch(&file)?;
            files = super::add_files(tree, id, &[(file, cached)])?;
        } else {
            let bytes = downloader
                .get(&url)?
                .ok_or_else(|| whatever!("missing source at {url}"))?;
            let hash = hex::encode(Sha256::digest(&bytes));
            let file = RemoteFile::with_url(name, url.clone(), &hash)?;
            let path = format!("{dir}/{}", file.name);
            fs::write(tree.join(&path), &bytes).whatever("unable to write declared source")?;
            files.push(SourceFile {
                path: path.into(),
                size: bytes.len() as u64,
                url: Some(url.as_str().into()),
                sha256: hash.into(),
            });
        }
    }
    for (name, (hash, directory)) in &materials.files {
        let source = resolve(directory, &format!("files/{hash}"))
            .whatever("missing retained component file")?;
        let path = format!("{dir}/{name}");
        let target = tree.join(&path);
        let mut input = fs::File::open(source).whatever("unable to open retained source")?;
        let mut output = fs::File::create_new(&target)
            .whatever_with(|_| format!("unable to create unique source file {path}"))?;
        let size =
            std::io::copy(&mut input, &mut output).whatever("unable to copy declared source")?;
        if inputs::hash(&target)? != hash.as_str() {
            bail!("digest mismatch for {path}");
        }
        files.push(SourceFile {
            path: path.into(),
            url: None,
            size,
            sha256: hash.clone(),
        });
    }
    if files.is_empty() {
        bail!(
            "no sources declared for {} {}. Supply sources or exempt the component with a reason.",
            id.name,
            id.version
        );
    }
    Ok(files)
}
