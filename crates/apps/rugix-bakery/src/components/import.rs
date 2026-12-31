//! Read the shared package metadata from SPDX 2 and CycloneDX JSON.

use reportify::bail;
use serde::Deserialize;
use std::path::Path;

use crate::config::components::Component;
use crate::BakeryResult;

#[derive(Deserialize)]
struct Document {
    #[serde(rename = "spdxVersion")]
    spdx_version: Option<String>,
    #[serde(rename = "bomFormat")]
    bom_format: Option<String>,
    packages: Option<Vec<Package>>,
    components: Option<Vec<Package>>,
}

#[derive(Deserialize)]
struct Package {
    #[serde(rename = "SPDXID")]
    spdx_id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    group: Option<String>,
    name: String,
    #[serde(alias = "versionInfo")]
    version: Option<String>,
    purl: Option<String>,
    #[serde(default)]
    properties: Vec<Property>,
    #[serde(rename = "externalRefs", default)]
    references: Vec<Reference>,
    #[serde(rename = "licenseConcluded")]
    concluded: Option<String>,
    #[serde(rename = "licenseDeclared")]
    declared: Option<String>,
    #[serde(default)]
    licenses: Vec<License>,
    #[serde(default)]
    components: Vec<Package>,
}

#[derive(Deserialize)]
struct Property {
    name: String,
    value: Option<String>,
}

#[derive(Deserialize)]
struct Reference {
    #[serde(rename = "referenceType")]
    kind: String,
    #[serde(rename = "referenceLocator")]
    locator: String,
}

#[derive(Deserialize)]
struct License {
    expression: Option<String>,
    license: Option<Identifier>,
}
#[derive(Deserialize)]
struct Identifier {
    id: Option<String>,
}

pub fn read(path: &Path) -> BakeryResult<Vec<Component>> {
    let doc: Document = crate::config::load_json(path)?;
    let mut pending = if doc
        .spdx_version
        .is_some_and(|version| version.starts_with("SPDX-2."))
    {
        doc.packages.unwrap_or_default()
    } else if doc.bom_format.as_deref() == Some("CycloneDX") {
        doc.components.unwrap_or_default()
    } else {
        bail!("expected an SPDX 2 or CycloneDX JSON document at {path:?}");
    };
    let mut components = Vec::new();
    while let Some(package) = pending.pop() {
        pending.extend(package.components);
        if package
            .spdx_id
            .as_deref()
            .is_some_and(|id| id.starts_with("SPDXRef-DocumentRoot-Directory-"))
        {
            continue;
        }
        if matches!(package.kind.as_deref(), Some("file" | "operating-system")) {
            continue;
        }
        let name = match package.group.filter(|group| !group.is_empty()) {
            Some(group) => format!("{group}/{}", package.name),
            None => package.name,
        };
        let mut component = Component::new(
            name,
            package.version.unwrap_or_else(|| "NOASSERTION".into()),
        );
        let architecture = package
            .references
            .iter()
            .find(|r| r.kind == "rugix-architecture")
            .map(|r| r.locator.as_str())
            .or_else(|| {
                package
                    .properties
                    .iter()
                    .find(|p| p.name == "rugix:architecture")?
                    .value
                    .as_deref()
            })
            .map(str::to_owned);
        component.purl = package
            .purl
            .or_else(|| {
                package
                    .references
                    .into_iter()
                    .find(|r| r.kind == "purl")
                    .map(|r| r.locator)
            })
            .map(Into::into);
        if let Some(purl) = component
            .purl
            .as_deref()
            .filter(|p| p.starts_with("pkg:deb/"))
        {
            component.architecture = purl
                .split_once('?')
                .and_then(|(_, query)| query.split('&').find_map(|pair| pair.strip_prefix("arch=")))
                .map(Into::into);
        }
        if let Some(arch) = architecture {
            component.architecture = Some(arch.into());
        }
        let expression = match &package.licenses[..] {
            [single] => single
                .expression
                .as_ref()
                .or_else(|| single.license.as_ref()?.id.as_ref()),
            _ => None,
        };
        component.license = [
            package.concluded.as_ref(),
            package.declared.as_ref(),
            expression,
        ]
        .into_iter()
        .flatten()
        .find(|value| spdx::Expression::parse(value).is_ok())
        .map(|value| value.as_str().into());
        components.push(component);
    }
    Ok(components)
}
