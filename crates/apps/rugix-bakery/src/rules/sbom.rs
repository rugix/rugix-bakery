//! Syft inventories with deterministic document identities and creation times.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use reportify::{whatever, ResultExt};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use uuid::Uuid;

use crate::config::build_context::BuildContext;
use crate::config::components::{Component, Distribution, Inventory};
use crate::BakeryResult;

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
        let mut inventory = super::inventory::collect(inputs)?;
        super::inventory::scan(&mut inventory, &outputs.join("sbom.cdx.json"))?;
        fs::write(
            outputs.join("components.json"),
            serde_json::to_vec_pretty(&inventory)
                .whatever("unable to encode component inventory")?,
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
        normalize_pair(outputs, "bundle", &timestamp)?;
    }
    normalize_pair(outputs, "sbom", &timestamp)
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
    let mut refs = BTreeMap::new();
    let mut links = Vec::new();
    for (index, entry) in inventory.components.iter().enumerate() {
        let c = &entry.component;
        if c.distribution
            .is_some_and(|d| d != Distribution::Both && d != target)
        {
            continue;
        }
        let existing = packages.iter().find(|p| {
            p.string("name") == Some(&c.name)
                && p.string(version).unwrap_or("NOASSERTION") == c.version
        });
        let id = if let Some(id) = existing.and_then(|p| p.string(identifier)) {
            id.to_owned()
        } else {
            let id = format!("SPDXRef-Rugix-{index}");
            let mut item = Document::default();
            item.set("name", &c.name)?;
            item.set(version, &c.version)?;
            item.set(identifier, &id)?;
            match format {
                Format::Spdx => spdx(&mut item, c)?,
                Format::CycloneDx => cyclonedx(&mut item, c)?,
            }
            packages.push(item);
            id
        };
        refs.insert(&c.name, id.clone());
        if let Some(dependencies) = &c.dependencies {
            links.push((id, dependencies));
        }
    }
    for (id, names) in links {
        let targets: Vec<_> = names.iter().filter_map(|name| refs.get(name)).collect();
        match format {
            Format::Spdx => {
                for target in targets {
                    let mut edge = Document::default();
                    edge.set("spdxElementId", &id)?;
                    edge.set("relatedSpdxElement", target)?;
                    edge.set("relationshipType", &"DEPENDS_ON")?;
                    relationships.push(edge);
                }
            }
            Format::CycloneDx => {
                let mut edge = Document::default();
                edge.set("ref", &id)?;
                edge.set("dependsOn", &targets)?;
                relationships.push(edge);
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
    item.set("filesAnalyzed", &false)?;
    item.set(
        "downloadLocation",
        &c.source_url.as_deref().unwrap_or("NOASSERTION"),
    )?;
    item.set("copyrightText", &"NOASSERTION")?;
    item.set("licenseConcluded", &"NOASSERTION")?;
    item.set(
        "licenseDeclared",
        &c.license.as_deref().unwrap_or("NOASSERTION"),
    )?;
    if let Some(purl) = &c.purl {
        item.set(
            "externalRefs",
            &[BTreeMap::from([
                ("referenceCategory", "PACKAGE-MANAGER"),
                ("referenceType", "purl"),
                ("referenceLocator", purl.as_str()),
            ])],
        )?;
    }
    Ok(())
}

fn cyclonedx(item: &mut Document, c: &Component) -> BakeryResult<()> {
    item.set("type", &"library")?;
    if let Some(purl) = &c.purl {
        item.set("purl", purl)?;
    }
    if let Some(expression) = &c.license {
        item.set("licenses", &[BTreeMap::from([("expression", expression)])])?;
    }
    Ok(())
}
