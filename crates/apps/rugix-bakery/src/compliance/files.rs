//! Inspect prepared filesystem trees without following symlinks. The Debian
//! database supplies claims, never the list of files to inspect.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use reportify::{whatever, ResultExt};
use sha2::{Digest, Sha256};
use sidex::types::Str;

use crate::config::compliance::{FileClaim, FileInventory, FileRecord, MissingFile};
use crate::config::components::Inventory;
use crate::rules::sources::packages;
use crate::BakeryResult;

#[derive(Default)]
struct Claims {
    owners: BTreeMap<(Str, Str, Option<Str>), BTreeSet<String>>,
    declared: bool,
}

impl Claims {
    fn records(&self) -> sidex::types::Seq<FileClaim> {
        self.owners
            .iter()
            .map(|((name, version, architecture), digests)| FileClaim {
                name: name.clone(),
                version: version.clone(),
                architecture: architecture.clone(),
                expected_md5: digests.iter().map(|s| s.as_str().into()).collect(),
            })
            .collect()
    }

    fn names(&self) -> sidex::types::Seq<Str> {
        self.owners
            .keys()
            .map(|(name, _, _)| name.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn checksums(&self) -> BTreeSet<String> {
        self.owners.values().flatten().cloned().collect()
    }
}

pub fn execute() -> BakeryResult<()> {
    let inputs = Path::new("/run/rugix/bakery/work/inputs");
    let inventory: Inventory = crate::config::load_json(&inputs.join("inventory"))?;
    let mut result = FileInventory::new(1, Default::default(), Default::default());
    for tree in ["rootfs", "boot", "config"] {
        let root = inputs.join(tree);
        let mut claims = if tree == "rootfs" {
            read_dpkg_file_claims(&root)?
        } else {
            BTreeMap::new()
        };
        for entry in &inventory.components {
            for path in entry.component.files.iter().flatten() {
                let (owner_tree, relative) = if let Some(rest) = path.strip_prefix("/boot/") {
                    ("boot", rest)
                } else if let Some(rest) = path.strip_prefix("/config/") {
                    ("config", rest)
                } else {
                    ("rootfs", path.as_str())
                };
                if tree != owner_tree {
                    continue;
                }
                let key = physical(&root, relative)?;
                let claim = claims.entry(key).or_default();
                let c = &entry.component;
                claim
                    .owners
                    .entry((c.name.clone(), c.version.clone(), c.architecture.clone()))
                    .or_default();
                claim.declared = true;
            }
        }
        walk(&root, tree, &mut claims, &mut result)?;
        for (path, claim) in claims {
            if claim.declared || !claim.checksums().is_empty() {
                result.missing.push(MissingFile {
                    path: display_path(tree, &path).into(),
                    tree: tree.into(),
                    owners: claim.names(),
                    claims: claim.records(),
                });
            }
        }
    }
    let mut inventory = result;
    inventory
        .files
        .sort_by(|a, b| (&a.path, &a.tree).cmp(&(&b.path, &b.tree)));
    super::write_json(
        Path::new("/run/rugix/bakery/work/outputs/files.json"),
        &inventory,
    )
}

fn display_path(tree: &str, relative: &str) -> String {
    if tree == "rootfs" {
        format!("/{relative}")
    } else {
        format!("/{tree}/{relative}")
    }
}

/// Resolve directory aliases such as /bin -> usr/bin, keeping the final
/// symlink itself as the claimed object. Never follow links outside the tree.
fn physical(root: &Path, path: &str) -> BakeryResult<String> {
    let relative = path.trim_start_matches('/');
    let path = Path::new(relative);
    let Some(name) = path.file_name() else {
        return Ok(relative.to_owned());
    };
    let parent = path.parent().and_then(Path::to_str).unwrap_or("");
    if parent.is_empty() {
        return Ok(relative.to_owned());
    }
    let directory = match packages::resolve(root, parent) {
        Ok(path) => path,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(relative.to_owned())
        }
        Err(error) => return Err(error).whatever("unable to resolve package path"),
    };
    let physical = directory
        .strip_prefix(root)
        .whatever("package path outside filesystem")?
        .join(name);
    Ok(physical
        .to_str()
        .ok_or_else(|| whatever!("invalid package path"))?
        .to_owned())
}

fn read_dpkg_file_claims(root: &Path) -> BakeryResult<BTreeMap<String, Claims>> {
    let mut claims = BTreeMap::<String, Claims>::new();
    for package in packages::installed(root)? {
        let owner = (
            package.name.clone(),
            package.version.clone(),
            Some(package.architecture.clone()),
        );
        for suffix in ["list", "md5sums"] {
            let Some(contents) = read_info(root, &package.name, &package.architecture, suffix)?
            else {
                continue;
            };
            for line in contents.lines() {
                if suffix == "list" {
                    claims
                        .entry(physical(root, line)?)
                        .or_default()
                        .owners
                        .entry(owner.clone())
                        .or_default();
                } else if let Some((hash, path)) = line.split_once("  ") {
                    let claim = claims
                        .entry(physical(root, path.trim_start_matches("./"))?)
                        .or_default();
                    claim
                        .owners
                        .entry(owner.clone())
                        .or_default()
                        .insert(hash.to_owned());
                }
            }
        }
    }
    Ok(claims)
}

fn read_info(
    root: &Path,
    name: &str,
    architecture: &str,
    suffix: &str,
) -> BakeryResult<Option<String>> {
    for base in [format!("{name}:{architecture}"), name.to_owned()] {
        let path = format!("var/lib/dpkg/info/{base}.{suffix}");
        match packages::resolve(root, &path).and_then(fs::read_to_string) {
            Ok(text) => return Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).whatever_with(|_| format!("unable to read {path}")),
        }
    }
    Ok(None)
}

fn walk(
    root: &Path,
    tree: &str,
    claims: &mut BTreeMap<String, Claims>,
    inventory: &mut FileInventory,
) -> BakeryResult<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for file in fs::read_dir(&dir).whatever_with(|_| format!("unable to read {dir:?}"))? {
            let file = file.whatever("unable to enumerate files")?;
            let path = file.path();
            let metadata = file.metadata().whatever("unable to read file metadata")?;
            let relative = path
                .strip_prefix(root)
                .expect("path belongs to tree")
                .to_str()
                .ok_or_else(|| whatever!("non-UTF-8 file name {path:?}"))?;
            let name = display_path(tree, relative);
            if metadata.is_dir() {
                if claims.get(relative).is_some_and(|c| c.declared) {
                    reportify::bail!(
                        "component file {name} is a directory. Declare individual files"
                    );
                }
                pending.push(path);
                continue;
            }
            let claim = claims.remove(relative).unwrap_or_default();
            let mut record = FileRecord {
                path: name.into(),
                tree: tree.into(),
                mode: metadata.mode(),
                size: metadata.len(),
                sha256: None,
                target: None,
                owners: claim.names(),
                claims: claim.records(),
                modified: None,
            };
            if metadata.is_file() {
                let (hash, modified) = hash_and_check_file(&path, &claim.checksums())?;
                record.sha256 = Some(hash.into());
                record.modified = modified;
            } else if metadata.is_symlink() {
                let target = fs::read_link(&path).whatever("unable to read symlink")?;
                record.target = Some(
                    target
                        .to_str()
                        .ok_or_else(|| whatever!("non-UTF-8 symlink {path:?}"))?
                        .into(),
                );
                if !claim.checksums().is_empty() {
                    record.modified = Some(true);
                }
            }
            inventory.files.push(record);
        }
    }
    Ok(())
}

fn hash_and_check_file(
    path: &Path,
    checksums: &BTreeSet<String>,
) -> BakeryResult<(String, Option<bool>)> {
    let mut input = File::open(path).whatever_with(|_| format!("unable to read {path:?}"))?;
    let mut sha = Sha256::new();
    let mut md5 = (!checksums.is_empty()).then(md5::Context::new);
    let mut buffer = [0; 65536];
    loop {
        let n = input.read(&mut buffer).whatever("unable to hash file")?;
        if n == 0 {
            break;
        }
        sha.update(&buffer[..n]);
        if let Some(context) = &mut md5 {
            context.consume(&buffer[..n]);
        }
    }
    let modified = md5.map(|context| {
        let digest = format!("{:x}", context.finalize());
        checksums.iter().any(|expected| expected != &digest)
    });
    Ok((hex::encode(sha.finalize()), modified))
}
