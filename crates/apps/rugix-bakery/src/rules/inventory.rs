//! Combine package-manager evidence and build declarations before adding scanner
//! findings. A matching Debian package keeps its binary name and source identities.

use std::path::Path;

use crate::components::{self, declared_id};
use crate::config::components::{Component, Distribution, Entry, Inventory};
use crate::BakeryResult;

use super::sources::{boot_components, packages};

pub fn collect(inputs: &Path) -> BakeryResult<Inventory> {
    let mut inventory = Inventory::new(1, Default::default(), Default::default());
    for package in packages::installed(&inputs.join("rootfs"))? {
        let mut component = Component::new(package.name, package.version);
        component.architecture = Some(package.architecture);
        inventory.components.push(Entry::new(
            component,
            "dpkg",
            package.sources,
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
    for declaration in components::read(&inputs.join("records"))? {
        let mut entry = declaration.entry;
        let component = &mut entry.component;
        if let Some(name) = &component.package {
            let mut matching = inventory.components.iter_mut().filter(|candidate| {
                let existing = &candidate.component;
                existing.name == *name
                    && existing.version == component.version
                    && (component.architecture.is_none()
                        || component.architecture == existing.architecture)
            });
            if let Some(package) = matching.next().filter(|_| matching.next().is_none()) {
                component.name = name.clone();
                component.architecture = package.component.architecture.clone();
                entry.source_ids = package.source_ids.clone();
                if !entry.materials.is_empty() {
                    entry.source_ids.push(declared_id(component));
                }
                *package = entry;
                continue;
            }
            inventory
                .conflicts
                .push(format!("no unique installed package {name} {}", component.version).into());
        } else if entry.source_ids.is_empty() {
            entry.source_ids.push(declared_id(component));
        }
        merge(&mut inventory, entry);
    }
    Ok(inventory)
}

pub fn scan(inventory: &mut Inventory, path: &Path) -> BakeryResult<()> {
    for component in components::import::read(path)? {
        merge(
            inventory,
            Entry::new(component, "syft", Default::default(), Default::default()),
        );
    }
    Ok(())
}

fn merge(inventory: &mut Inventory, entry: Entry) {
    let new = &entry.component;
    for existing in &mut inventory.components {
        let old = &mut existing.component;
        if old.name != new.name
            || (old.architecture.is_some()
                && new.architecture.is_some()
                && old.architecture != new.architecture)
        {
            continue;
        }
        if old.version != new.version {
            if old.purl.is_some() && old.purl == new.purl
                || entry.origin != "syft" && !entry.origin.starts_with("sbom:")
            {
                inventory.conflicts.push(
                    format!("{} versions {} and {}", old.name, old.version, new.version).into(),
                );
            }
            continue;
        }
        for (field, left, right) in [
            ("license", &mut old.license, &new.license),
            ("purl", &mut old.purl, &new.purl),
            ("notice", &mut old.notice, &new.notice),
            ("source", &mut old.source_url, &new.source_url),
        ] {
            if left.is_none() {
                *left = right.clone();
            } else if right.is_some() && left != right {
                inventory.conflicts.push(
                    format!(
                        "{} {} has conflicting {field} metadata from {} and {}",
                        old.name, old.version, existing.origin, entry.origin
                    )
                    .into(),
                );
            }
        }
        for id in entry.source_ids {
            if !existing.source_ids.contains(&id) {
                existing.source_ids.push(id);
            }
        }
        for file in new.files.iter().flatten() {
            let files = old.files.get_or_insert_default();
            if !files.contains(file) {
                files.push(file.clone());
            }
        }
        return;
    }
    inventory.components.push(entry);
}
