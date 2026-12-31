//! Archive only the files explicitly contributed by each component.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use reportify::{bail, whatever, ResultExt};
use sha2::{Digest, Sha256};
use url::Url;

use super::download::{Downloader, RemoteFile};
use super::packages::resolve;
use crate::components::Declaration;
use crate::config::sources::{InstalledPackage, SourceFile, SourceId, SourceKind};
use crate::{inputs, BakeryResult};

pub fn sources(
    records: &Path,
    installed: &[InstalledPackage],
) -> BakeryResult<BTreeMap<SourceId, Declaration>> {
    let mut sources = BTreeMap::<SourceId, Declaration>::new();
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
        if let Some(other) = sources.get(&id) {
            if entry.materials != other.entry.materials
                || entry.component.source_url != other.entry.component.source_url
                || entry.component.source_sha256 != other.entry.component.source_sha256
            {
                bail!(
                    "conflicting source declarations for {} {}",
                    id.name,
                    id.version
                );
            }
        }
        sources.insert(id, declaration);
    }
    Ok(sources)
}

pub fn include(
    tree: &Path,
    id: &SourceId,
    declaration: &Declaration,
    downloader: &Downloader,
) -> BakeryResult<Vec<SourceFile>> {
    let dir = super::source_directory(id);
    fs::create_dir_all(tree.join(&dir)).whatever("unable to create declared source directory")?;
    let entry = &declaration.entry;
    let component = &entry.component;
    let mut files = Vec::new();
    if let Some(url) = &component.source_url {
        let url: Url = url
            .parse::<Url>()
            .whatever("invalid component source URL")?;
        let name = url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .filter(|name| !name.is_empty())
            .unwrap_or("source.tar");
        if let Some(hash) = &component.source_sha256 {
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
    for (name, hash) in entry.materials.iter().collect::<BTreeMap<_, _>>() {
        let source = resolve(&declaration.directory, &format!("files/{hash}"))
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
