//! Combine package-manager evidence and build declarations before adding scanner
//! findings. A matching Debian package keeps its binary name and source identities.

use std::path::Path;

use crate::components::{self, declared_id, Declaration};
use crate::config::components::{Component, Distribution, Entry, Inventory};
use crate::config::sources::InstalledPackage;
use crate::BakeryResult;
use sidex::types::{Seq, Str};

use super::sources::{boot_components, packages};

pub fn collect(inputs: &Path) -> BakeryResult<Inventory> {
    let mut inventory = Inventory::new(1, Default::default(), Default::default());
    let installed = packages::installed(&inputs.join("rootfs"))?;
    for package in &installed {
        let mut component = Component::new(package.name.clone(), package.version.clone());
        component.architecture = Some(package.architecture.clone());
        inventory.components.push(Entry::new(
            component,
            "dpkg",
            package.sources.clone(),
            Default::default(),
        ));
    }
    for id in boot_components()?.into_keys() {
        let mut component = Component::new(id.name.clone(), id.version.clone());
        component.distribution = Some(match id.name.as_str() {
            "efi-stub" => Distribution::Both,
            _ => Distribution::Image,
        });
        inventory.components.push(Entry::new(
            component,
            "bakery",
            vec![id].into(),
            Default::default(),
        ));
    }
    let mut embedded = Vec::new();
    for declaration in resolve(&inputs.join("records"), &installed)? {
        let entry = declaration.entry;
        if let Some(package) = &entry.component.package {
            if !entry
                .source_ids
                .iter()
                .any(|id| id.kind == crate::config::sources::SourceKind::Debian)
            {
                inventory.conflicts.push(
                    format!(
                        "no unique installed package {package} {}",
                        entry.component.version
                    )
                    .into(),
                );
            }
        }
        for child in declaration.embedded {
            embedded.push(Entry::new(
                child,
                format!("sbom:{}/{}", entry.origin, entry.component.name),
                entry.source_ids.clone(),
                Default::default(),
            ));
        }
        merge(&mut inventory, entry, false);
    }
    for entry in embedded {
        merge(&mut inventory, entry, false);
    }
    Ok(inventory)
}

/// Bind upstream declarations to the installed package before either consumer
/// decides which files belong to a source. The upstream ID survives a rename.
pub fn resolve(records: &Path, installed: &[InstalledPackage]) -> BakeryResult<Vec<Declaration>> {
    let mut declarations = components::read(records)?;
    for declaration in &mut declarations {
        let entry = &mut declaration.entry;
        let c = &mut entry.component;
        let id = declared_id(c);
        if let Some(package) = &c.package {
            let mut candidates = installed.iter().filter(|p| {
                p.name == *package
                    && p.version == c.version
                    && c.architecture.as_ref().is_none_or(|a| a == &p.architecture)
            });
            if let Some(p) = candidates.next().filter(|_| candidates.next().is_none()) {
                c.name = p.name.clone();
                c.architecture = Some(p.architecture.clone());
                entry.source_ids = p.sources.clone();
                if entry.materials.is_empty() && c.source_url.is_none() {
                    continue;
                }
                // The Debian Rugix source collector already includes the upstream tarball.
                if entry.materials.is_empty()
                    && p.sources.iter().any(|id| id.name == packages::RUGIX_SOURCE)
                {
                    continue;
                }
            }
        }
        entry.source_ids.push(id);
    }
    Ok(declarations)
}

pub fn scan(inventory: &mut Inventory, path: &Path) -> BakeryResult<()> {
    for component in components::import::read(path)? {
        merge(
            inventory,
            Entry::new(component, "syft", Default::default(), Default::default()),
            true,
        );
    }
    for entry in &inventory.components {
        for name in entry.component.dependencies.iter().flatten() {
            if inventory
                .components
                .iter()
                .filter(|e| components::references(&e.component).any(|key| key == name.as_str()))
                .count()
                != 1
            {
                inventory.conflicts.push(
                    format!(
                        "{} has unresolved or ambiguous dependency {name}",
                        entry.component.name
                    )
                    .into(),
                );
            }
        }
    }
    Ok(())
}

fn union(left: &mut Option<Seq<Str>>, right: Option<Seq<Str>>) {
    for value in right.into_iter().flatten() {
        let items = left.get_or_insert_default();
        if !items.contains(&value) {
            items.push(value);
        }
    }
}

/// Identifiers refine a name and version. Debian and non-Debian PURLs
/// cannot identify the same binary, even before Syft supplies a Debian PURL.
#[derive(Clone, Copy)]
pub struct Identity<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub architecture: Option<&'a str>,
    pub purl: Option<&'a str>,
    pub debian: bool,
}

impl<'a> Identity<'a> {
    pub fn entry(entry: &'a Entry) -> Self {
        let c = &entry.component;
        Self {
            name: &c.name,
            version: &c.version,
            architecture: c.architecture.as_deref(),
            purl: c.purl.as_deref(),
            debian: entry.origin == "dpkg" || c.package.is_some(),
        }
    }

    pub fn matches(self, other: Self) -> bool {
        if self.name != other.name || self.version != other.version {
            return false;
        }
        if self.debian && other.purl.is_some_and(|p| !p.starts_with("pkg:deb/"))
            || other.debian && self.purl.is_some_and(|p| !p.starts_with("pkg:deb/"))
        {
            return false;
        }
        if let (Some(a), Some(b)) = (self.architecture, other.architecture) {
            if a != b {
                return false;
            }
        }
        match (self.purl, other.purl) {
            (Some(a), Some(b)) if a.starts_with("pkg:deb/") && b.starts_with("pkg:deb/") => {
                let qualifiers = |value: &'a str| {
                    value
                        .split(['?', '&'])
                        .filter(|p| !p.starts_with("distro="))
                };
                qualifiers(a).eq(qualifiers(b))
            }
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    }
}

fn merge(inventory: &mut Inventory, entry: Entry, scanner: bool) {
    let new = &entry.component;
    let mut candidates = inventory
        .components
        .iter_mut()
        .filter(|existing| Identity::entry(existing).matches(Identity::entry(&entry)));
    let Some(existing) = candidates.next() else {
        if !entry.origin.starts_with("sbom:")
            && inventory.components.iter().any(|e| {
                e.component.name == new.name
                    && e.component.version != new.version
                    && e.component.purl == new.purl
            })
        {
            inventory.conflicts.push(
                format!(
                    "{} has multiple versions including {}",
                    new.name, new.version
                )
                .into(),
            );
        }
        inventory.components.push(entry);
        return;
    };
    if candidates.next().is_some() {
        inventory
            .conflicts
            .push(format!("ambiguous component {} {}", new.name, new.version).into());
        inventory.components.push(entry);
        return;
    }
    let old = &mut existing.component;
    if !scanner {
        if existing.origin == "dpkg" && new.package.is_some() {
            existing.origin = entry.origin.clone();
            old.distribution = new.distribution;
        } else if old.distribution != new.distribution {
            old.distribution = Some(Distribution::Both);
        }
    }
    for (field, left, right) in [
        ("architecture", &mut old.architecture, &new.architecture),
        ("package", &mut old.package, &new.package),
        ("license", &mut old.license, &new.license),
        ("purl", &mut old.purl, &new.purl),
        ("supplier", &mut old.supplier, &new.supplier),
        ("homepage", &mut old.homepage, &new.homepage),
        ("source", &mut old.source_url, &new.source_url),
        ("digest", &mut old.source_sha256, &new.source_sha256),
        ("input", &mut old.source_input, &new.source_input),
    ] {
        if left.is_none() {
            *left = right.clone();
        } else if right.is_some() && left != right {
            inventory.conflicts.push(
                format!(
                    "{} {} has conflicting {field} metadata from {} ({left:?}) and {} ({right:?})",
                    old.name, old.version, existing.origin, entry.origin
                )
                .into(),
            );
        }
    }
    if let Some(text) = &new.notice {
        match &old.notice {
            None => old.notice = Some(text.clone()),
            Some(existing)
                if existing != text
                    && !existing.split("\n\n").any(|part| part == text.as_str()) =>
            {
                old.notice = Some(format!("{existing}\n\n{text}").into());
            }
            _ => (),
        }
    }
    for id in entry.source_ids {
        if !existing.source_ids.contains(&id) {
            existing.source_ids.push(id);
        }
    }
    for (name, hash) in entry.materials {
        if let Some(previous) = existing.materials.insert(name.clone(), hash.clone()) {
            if previous != hash {
                inventory.conflicts.push(
                    format!(
                        "{} has conflicting material {name} ({previous} and {hash})",
                        old.name
                    )
                    .into(),
                );
            }
        }
    }
    union(&mut old.files, entry.component.files);
    union(&mut old.dependencies, entry.component.dependencies);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A vendor's package list can overlap the rootfs without changing which
    /// Debian binaries ship in updates. PURLs disambiguate other ecosystems.
    #[test]
    fn embedded_and_multiarch() {
        let mut inventory = Inventory::new(1, Default::default(), Default::default());
        let add = |c, origin| Entry::new(c, origin, Default::default(), Default::default());
        for arch in ["amd64", "armhf"] {
            let mut c = Component::new("lib", "1");
            c.architecture = Some(arch.into());
            merge(&mut inventory, add(c, "dpkg"), false);
        }
        let mut embedded = Component::new("lib", "1");
        embedded.architecture = Some("armhf".into());
        embedded.distribution = Some(Distribution::Image);
        embedded.purl = Some("pkg:deb/debian/lib@1?arch=armhf".into());
        merge(&mut inventory, add(embedded, "sbom:vendor"), false);
        let mut library = Component::new("lib", "1");
        library.purl = Some("pkg:cargo/lib@1".into());
        merge(&mut inventory, add(library, "syft"), true);
        assert_eq!(inventory.components.len(), 3);
        assert_eq!(
            inventory.components[1].component.distribution,
            Some(Distribution::Both)
        );
        assert_eq!(inventory.components[2].origin, "syft");
        assert!(inventory.conflicts.is_empty());
    }
}
