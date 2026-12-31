//! Evidence contributed by recipes and rules. Each registration is self-contained
//! so that copying a cached output also copies its notices and retained sources.

use std::fs;
use std::path::{Path, PathBuf};

use reportify::{bail, ResultExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::components::{Component, Entry};
use crate::config::sources::{SourceId, SourceKind};
use crate::{inputs, BakeryResult};

pub mod import;
mod register;
pub use register::Command;

pub fn register_static(
    components: Option<&[Component]>,
    base: &Path,
    destination: &Path,
    origin: &str,
) -> BakeryResult<()> {
    for component in components.into_iter().flatten() {
        register::save(component.clone(), Some(base), destination, origin)?;
    }
    Ok(())
}

/// Debian's distro qualifier describes the scanning environment. Ignore
/// that qualifier for dependency lookup and retain the other qualifiers.
pub fn reference_key(value: &str) -> String {
    if value.starts_with("pkg:deb/") {
        if let Some((name, query)) = value.split_once('?') {
            let mut fields: Vec<_> = query
                .split('&')
                .filter(|field| !field.starts_with("distro="))
                .collect();
            fields.sort_unstable();
            if fields.is_empty() {
                return name.to_owned();
            }
            return format!("{name}?{}", fields.join("&"));
        }
    }
    value.to_owned()
}

pub fn references(component: &Component) -> impl Iterator<Item = String> + '_ {
    [
        component.name.to_string(),
        format!("{}@{}", component.name, component.version),
    ]
    .into_iter()
    .chain(component.purl.iter().map(|p| reference_key(p)))
}

pub fn reference(component: &Component) -> String {
    component
        .purl
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("{}@{}", component.name, component.version))
}

pub fn declared_id(component: &Component) -> SourceId {
    SourceId::new(
        SourceKind::Declared,
        component.name.clone(),
        component.version.clone(),
    )
}

fn check_name(value: &str) -> BakeryResult<()> {
    if matches!(value, "" | "." | "..")
        || value.contains(['/', '\\', '%'])
        || value.chars().any(char::is_control)
    {
        bail!("invalid component path segment {value:?}");
    }
    Ok(())
}

fn digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate(component: &Component) -> BakeryResult<()> {
    check_name(&component.name)?;
    check_name(&component.version)?;
    for file in component.files.iter().flatten() {
        if !file.starts_with('/') || file.split('/').any(|p| p == "..") {
            bail!("expected an absolute target path for {file:?}");
        }
    }
    if let Some(url) = &component.source_url {
        inputs::helper::validate_lockable_url(url)?;
        if !url.starts_with("https://") {
            bail!("component sources require HTTPS");
        }
    }
    if let Some(hash) = &component.source_sha256 {
        if !digest(hash) || component.source_url.is_none() {
            bail!("expected a source URL and SHA-256 digest");
        }
    }
    if let Some(expression) = &component.license {
        spdx::Expression::parse(expression)
            .whatever_with(|_| format!("invalid SPDX expression {expression:?}"))?;
    }
    Ok(())
}

/// Keep embedded packages with their exact parent through cache replay.
#[derive(Serialize, Deserialize)]
struct Registration {
    entry: Entry,
    embedded: Vec<Component>,
}

fn store(dir: &Path, registration: Registration) -> BakeryResult<()> {
    let bytes = serde_json::to_vec(&registration).whatever("unable to encode component record")?;
    let name = format!("{}.component.json", hex::encode(Sha256::digest(&bytes)));
    fs::create_dir_all(dir).whatever("unable to create component directory")?;
    fs::write(dir.join(name), bytes).whatever("unable to record component")
}

pub struct Declaration {
    pub embedded: Vec<Component>,
    pub entry: Entry,
    pub directory: PathBuf,
}

/// Read only records, never arbitrary paths from the declaring build environment.
pub fn read(root: &Path) -> BakeryResult<Vec<Declaration>> {
    let mut pending = vec![root.to_owned()];
    let mut records = Vec::new();
    while let Some(dir) = pending.pop() {
        for file in fs::read_dir(&dir).whatever("unable to read component directory")? {
            let file = file.whatever("unable to enumerate component records")?;
            let ty = file
                .file_type()
                .whatever("unable to inspect component record")?;
            if ty.is_dir() {
                pending.push(file.path());
            } else if ty.is_file()
                && file
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".component.json")
            {
                records.push(file.path());
            }
        }
    }
    records.sort();
    let mut declarations = Vec::new();
    for path in records {
        let directory = path.parent().expect("record in directory").to_owned();
        let Registration { entry, embedded } = crate::config::load_json(&path)?;
        validate(&entry.component)?;
        if !entry.source_ids.is_empty() {
            bail!("unexpected source references in component declaration");
        }
        for (name, hash) in &entry.materials {
            check_name(name)?;
            if !digest(hash) {
                bail!("invalid component material digest");
            }
        }
        declarations.push(Declaration {
            entry,
            directory,
            embedded,
        });
    }
    Ok(declarations)
}
