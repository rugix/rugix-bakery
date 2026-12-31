//! Syft inventories with deterministic document identities and creation times.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use reportify::{whatever, ResultExt};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use uuid::Uuid;

use crate::config::build_context::BuildContext;
use crate::config::components::{Component, Distribution, Inventory};
use crate::BakeryResult;

use super::inventory::Identity;
use super::{epoch_command, run};

/// Preserve Syft's third-party document fields while normalizing volatile metadata.
pub fn execute(components: bool) -> BakeryResult<()> {
    let inputs = Path::new("/run/rugix/bakery/work/inputs");
    let outputs = Path::new("/run/rugix/bakery/work/outputs");
    let context: BuildContext =
        crate::config::load_json(Path::new("/run/rugix/bakery/work/inputs/context"))?;
    run(epoch_command("syft", context.source_date_epoch)?.args([
        if components {
            "/run/rugix/bakery/work/inputs/rootfs"
        } else {
            "/run/rugix/bakery/work/inputs/tree"
        },
        "--source-name",
        &context.system,
        "--source-version",
        &context.release_version,
        "--quiet",
        "-o",
        "spdx-json=/run/rugix/bakery/work/outputs/sbom.spdx.json",
        "-o",
        "cyclonedx-json=/run/rugix/bakery/work/outputs/sbom.cdx.json",
    ]))?;
    let timestamp = jiff::Timestamp::from_second(
        i64::try_from(context.source_date_epoch).whatever("source date is out of range")?,
    )
    .whatever("source date is out of range")?
    .to_string();
    if components {
        augment(inputs, outputs)?;
        normalize_pair(outputs, "bundle", &timestamp)?;
    }
    normalize_pair(outputs, "sbom", &timestamp)
}

fn augment(inputs: &Path, outputs: &Path) -> BakeryResult<()> {
    let mut inventory = super::inventory::collect(inputs)?;
    super::inventory::scan(&mut inventory, &outputs.join("sbom.cdx.json"))?;
    fs::write(
        outputs.join("components.json"),
        serde_json::to_vec_pretty(&inventory).whatever("unable to encode component inventory")?,
    )
    .whatever("unable to write component inventory")?;
    for format in [Format::Spdx, Format::CycloneDx] {
        let extension = match format {
            Format::Spdx => "spdx",
            Format::CycloneDx => "cdx",
        };
        let path = outputs.join(format!("sbom.{extension}.json"));
        let bundle = outputs.join(format!("bundle.{extension}.json"));
        fs::copy(&path, &bundle).whatever("unable to stage bundle inventory")?;
        extend(&path, format, &inventory, Distribution::Image)?;
        extend(&bundle, format, &inventory, Distribution::Bundle)?;
    }
    Ok(())
}

fn normalize_pair(outputs: &Path, prefix: &str, timestamp: &str) -> BakeryResult<()> {
    normalize(
        &outputs.join(format!("{prefix}.spdx.json")),
        "creationInfo",
        "created",
        "documentNamespace",
        "https://rugix.org/sbom/",
        timestamp,
    )?;
    normalize(
        &outputs.join(format!("{prefix}.cdx.json")),
        "metadata",
        "timestamp",
        "serialNumber",
        "urn:uuid:",
        timestamp,
    )
}

/// A third-party JSON object, preserving fields outside the metadata we own.
#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
struct Document(BTreeMap<String, Box<RawValue>>);

impl Document {
    fn set(&mut self, key: &str, value: &impl Serialize) -> BakeryResult<()> {
        let raw =
            serde_json::value::to_raw_value(value).whatever("unable to encode inventory field")?;
        self.0.insert(key.to_owned(), raw);
        Ok(())
    }
}

fn normalize(
    path: &Path,
    metadata_key: &str,
    timestamp_key: &str,
    identity_key: &str,
    identity_prefix: &str,
    timestamp: &str,
) -> BakeryResult<()> {
    let mut document: Document = crate::config::load_json(path)?;
    let raw = document
        .0
        .get(metadata_key)
        .ok_or_else(|| whatever!("software inventory has no {metadata_key}"))?;
    let mut metadata: Document =
        serde_json::from_str(raw.get()).whatever("invalid inventory metadata")?;
    metadata.set(timestamp_key, &timestamp)?;
    document.set(metadata_key, &metadata)?;
    document.set(identity_key, &"")?;
    let bytes = serde_json::to_vec(&document).whatever("unable to encode software inventory")?;
    let id = Uuid::new_v5(&Uuid::NAMESPACE_URL, &bytes);
    document.set(identity_key, &format!("{identity_prefix}{id}"))?;
    fs::write(
        path,
        serde_json::to_vec(&document).whatever("unable to encode software inventory")?,
    )
    .whatever("unable to write software inventory")
}

#[derive(Clone, Copy)]
enum Format {
    Spdx,
    CycloneDx,
}

impl Document {
    fn update_dependencies(
        &mut self,
        removed: &BTreeSet<String>,
        targets: &[&str],
    ) -> BakeryResult<()> {
        let mut dependencies = match self.0.get("dependsOn") {
            Some(value) => serde_json::from_str::<Vec<String>>(value.get())
                .whatever("invalid CycloneDX dependencies")?,
            None => Vec::new(),
        };
        dependencies.retain(|id| !removed.contains(id));
        for target in targets {
            if !dependencies.iter().any(|s| s == target) {
                dependencies.push(target.to_string());
            }
        }
        self.set("dependsOn", &dependencies)
    }

    fn package_url(&self) -> BakeryResult<Option<String>> {
        if let Some(url) = self.string("purl") {
            return Ok(Some(url.to_owned()));
        }
        let references = self.list("externalRefs")?;
        Ok(references
            .iter()
            .find(|r| r.string("referenceType") == Some("purl"))
            .and_then(|r| r.string("referenceLocator"))
            .map(str::to_owned))
    }

    fn list(&self, key: &str) -> BakeryResult<Vec<Document>> {
        let Some(value) = self.0.get(key) else {
            return Ok(Vec::new());
        };
        serde_json::from_str(value.get()).whatever_with(|_| format!("invalid {key} in SBOM"))
    }

    fn string(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .and_then(|v| serde_json::from_str(v.get()).ok())
    }
}

/// Keep both indexes. A scanner can omit the PURL in one of the two
/// formats, or spell a package name differently in SPDX and CycloneDX.
#[derive(Default)]
struct PackageIndex {
    names: BTreeMap<(String, String), Vec<usize>>,
    urls: BTreeMap<(String, String), Vec<usize>>,
    used: BTreeSet<usize>,
}

impl PackageIndex {
    fn new(packages: &[Document], version: &str) -> BakeryResult<Self> {
        let mut index = Self::default();
        for (i, item) in packages.iter().enumerate() {
            let Some(name) = item.string("name") else {
                continue;
            };
            let name = match item.string("group").filter(|s| !s.is_empty()) {
                Some(group) => format!("{group}/{name}"),
                None => name.to_owned(),
            };
            let version = item.string(version).unwrap_or("NOASSERTION").to_owned();
            index
                .names
                .entry((name, version.clone()))
                .or_default()
                .push(i);
            if let Some(purl) = item.package_url()? {
                index
                    .urls
                    .entry((crate::components::reference_key(&purl), version))
                    .or_default()
                    .push(i);
            }
        }
        Ok(index)
    }

    /// Take all scanner occurrences of a single unambiguous identity.
    fn take(&mut self, packages: &[Document], wanted: Identity) -> BakeryResult<Vec<usize>> {
        let version = wanted.version.to_owned();
        let indices = wanted
            .purl
            .and_then(|url| {
                self.urls
                    .get(&(crate::components::reference_key(url), version.clone()))
            })
            .or_else(|| self.names.get(&(wanted.name.to_owned(), version)));
        let mut matches = Vec::new();
        let mut identity = None;
        for &i in indices.into_iter().flatten() {
            if self.used.contains(&i) {
                continue;
            }
            let purl = packages[i].package_url()?;
            let arch = purl
                .as_deref()
                .and_then(|url| url.split_once('?'))
                .and_then(|(_, query)| query.split('&').find_map(|p| p.strip_prefix("arch=")));
            let id = Identity {
                name: wanted.name,
                version: wanted.version,
                architecture: arch,
                purl: purl.as_deref(),
                debian: false,
            };
            if !wanted.matches(id) {
                continue;
            }
            let key = purl.as_deref().map(crate::components::reference_key);
            if !matches.is_empty() && key != identity {
                return Ok(Vec::new());
            }
            identity = key;
            matches.push(i);
        }
        self.used.extend(&matches);
        Ok(matches)
    }
}

/// Keep Syft's identifiers and relationships intact. Generate identifiers only for
/// packages missing from this format, then connect the newly declared dependencies.
fn extend(
    path: &Path,
    format: Format,
    inventory: &Inventory,
    target: Distribution,
) -> BakeryResult<()> {
    let (items, version, identifier, edges) = match format {
        Format::Spdx => ("packages", "versionInfo", "SPDXID", "relationships"),
        Format::CycloneDx => ("components", "version", "bom-ref", "dependencies"),
    };
    let mut document: Document = crate::config::load_json(path)?;
    let mut packages = document.list(items)?;
    let mut relationships = document.list(edges)?;
    let mut index_by_package = PackageIndex::new(&packages, version)?;
    let mut removed = BTreeSet::new();
    let mut refs = BTreeMap::new();
    let mut links = Vec::new();
    for (index, entry) in inventory.components.iter().enumerate() {
        let c = &entry.component;
        let matches = index_by_package.take(&packages, Identity::entry(entry))?;
        if c.distribution
            .is_some_and(|d| d != Distribution::Both && d != target)
        {
            for i in matches {
                if let Some(id) = packages[i].string(identifier) {
                    removed.insert(id.to_owned());
                }
            }
            continue;
        }
        let existing = matches.first().copied();
        let item = if let Some(i) = existing {
            &mut packages[i]
        } else {
            let mut item = Document::default();
            item.set("name", &c.name)?;
            item.set(version, &c.version)?;
            packages.push(item);
            packages.last_mut().expect("just inserted")
        };
        let id = match item.string(identifier) {
            Some(id) => id.to_owned(),
            None => {
                let id = format!("SPDXRef-Rugix-{index}");
                item.set(identifier, &id)?;
                id
            }
        };
        match format {
            Format::Spdx => spdx(item, c)?,
            Format::CycloneDx => cyclonedx(item, c)?,
        }
        for name in crate::components::references(c) {
            refs.entry(name)
                .and_modify(|r| *r = None)
                .or_insert(Some(id.clone()));
        }
        if let Some(dependencies) = &c.dependencies {
            links.push((id, dependencies));
        }
    }
    packages.retain(|p| !p.string(identifier).is_some_and(|id| removed.contains(id)));
    relationships.retain(|edge| {
        !["spdxElementId", "relatedSpdxElement", "ref"]
            .iter()
            .any(|key| edge.string(key).is_some_and(|id| removed.contains(id)))
    });
    if matches!(format, Format::CycloneDx) {
        for edge in &mut relationships {
            edge.update_dependencies(&removed, &[])?;
        }
    }
    for (id, names) in links {
        let targets: Vec<_> = names
            .iter()
            .filter_map(|name| {
                refs.get(&crate::components::reference_key(name))?
                    .as_deref()
            })
            .collect();
        match format {
            Format::Spdx => {
                for target in targets {
                    let mut edge = Document::default();
                    edge.set("spdxElementId", &id)?;
                    edge.set("relatedSpdxElement", &target)?;
                    edge.set("relationshipType", &"DEPENDS_ON")?;
                    relationships.push(edge);
                }
            }
            Format::CycloneDx => {
                if let Some(existing) = relationships
                    .iter_mut()
                    .find(|e| e.string("ref") == Some(&id))
                {
                    existing.update_dependencies(&removed, &targets)?;
                } else {
                    let mut edge = Document::default();
                    edge.set("ref", &id)?;
                    edge.set("dependsOn", &targets)?;
                    relationships.push(edge);
                }
            }
        }
    }
    document.set(items, &packages)?;
    document.set(edges, &relationships)?;
    fs::write(
        path,
        serde_json::to_vec(&document).whatever("unable to encode SBOM")?,
    )
    .whatever("unable to write augmented SBOM")
}

fn spdx(item: &mut Document, c: &Component) -> BakeryResult<()> {
    if let Some(architecture) = &c.architecture {
        let mut references = item.list("externalRefs")?;
        let mut reference = Document::default();
        reference.set("referenceCategory", &"OTHER")?;
        reference.set("referenceType", &"rugix-architecture")?;
        reference.set("referenceLocator", architecture)?;
        references.push(reference);
        item.set("externalRefs", &references)?;
    }
    if !item.0.contains_key("filesAnalyzed") {
        item.set("filesAnalyzed", &false)?;
        item.set("copyrightText", &"NOASSERTION")?;
        item.set("licenseConcluded", &"NOASSERTION")?;
    }
    if c.source_url.is_some() || !item.0.contains_key("downloadLocation") {
        item.set(
            "downloadLocation",
            &c.source_url.as_deref().unwrap_or("NOASSERTION"),
        )?;
    }
    if c.license.is_some() || !item.0.contains_key("licenseDeclared") {
        item.set(
            "licenseDeclared",
            &c.license.as_deref().unwrap_or("NOASSERTION"),
        )?;
    }
    if let Some(supplier) = &c.supplier {
        item.set("supplier", &format!("Organization: {supplier}"))?;
    }
    if let Some(homepage) = &c.homepage {
        item.set("homepage", homepage)?;
    }
    if let Some(purl) = &c.purl {
        let mut references = item.list("externalRefs")?;
        if let Some(reference) = references
            .iter_mut()
            .find(|r| r.string("referenceType") == Some("purl"))
        {
            reference.set("referenceLocator", purl)?;
            item.set("externalRefs", &references)?;
        } else {
            let mut reference = Document::default();
            reference.set("referenceCategory", &"PACKAGE-MANAGER")?;
            reference.set("referenceType", &"purl")?;
            reference.set("referenceLocator", purl)?;
            references.push(reference);
            item.set("externalRefs", &references)?;
        }
    }
    Ok(())
}

fn cyclonedx(item: &mut Document, c: &Component) -> BakeryResult<()> {
    if let Some(architecture) = &c.architecture {
        let mut properties = item.list("properties")?;
        let mut property = Document::default();
        property.set("name", &"rugix:architecture")?;
        property.set("value", architecture)?;
        properties.push(property);
        item.set("properties", &properties)?;
    }
    if !item.0.contains_key("type") {
        item.set("type", &"library")?;
    }
    if let Some(supplier) = &c.supplier {
        item.set("supplier", &BTreeMap::from([("name", supplier)]))?;
    }
    if let Some(purl) = &c.purl {
        item.set("purl", purl)?;
    }
    if let Some(expression) = &c.license {
        item.set("licenses", &[BTreeMap::from([("expression", expression)])])?;
    }
    Ok(())
}
