//! Match evidence by identity. Reviews apply only to an exact finding and digest.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use reportify::{bail, ResultExt};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sidex::types::Str;

use crate::components::import;
use crate::config::compliance::{
    ComplianceConfig, ComplianceReport, FileInventory, Finding, Severity,
};
use crate::config::components::{Distribution, Inventory};
use crate::config::licenses::LicenseReport;
use crate::config::sources::{SourceContent, SourceManifest};
use crate::rules::inventory::Identity;
use crate::BakeryResult;

const CODES: &[&str] = &[
    "unknown-license",
    "missing-notice",
    "missing-source",
    "source-exemption",
    "missing-origin",
    "conflict",
    "missing-sbom",
    "unexpected-sbom",
    "unowned-executable",
    "unowned-firmware",
    "multiple-owners",
    "missing-file",
    "modified-file",
    "unverified-file",
    "stale-review",
];

pub fn assess(dir: &Path, policy: ComplianceConfig) -> BakeryResult<ComplianceReport> {
    validate(&policy)?;
    let inventory: Inventory = crate::config::load_json(&dir.join("components.json"))?;
    let licenses: LicenseReport = crate::config::load_json(&dir.join("licenses.json"))?;
    let notices = fs::read_to_string(dir.join("notices.txt")).whatever("unable to read notices")?;
    if notices != crate::rules::licenses::render_notices(&licenses) {
        bail!("notices.txt differs from the original attribution or shared texts in licenses.json");
    }
    let files: FileInventory = crate::config::load_json(&dir.join("files.json"))?;
    if inventory.version != 1 || licenses.version != 1 || files.version != 1 {
        bail!("unsupported release evidence version");
    }
    let sources = super::verify_source_archive(&dir.join("sources.tar"))?;
    let mut findings = Findings {
        policy: &policy,
        items: Vec::new(),
    };
    let distribution = check_components(&mut findings, &inventory, &licenses, &sources, &files)?;
    check_sboms(&mut findings, &inventory, dir)?;
    check_files(&mut findings, &files, &inventory)?;
    for review in policy.reviews.iter().flatten() {
        if !findings.items.iter().any(|f| {
            f.review
                .as_ref()
                .is_some_and(|r| r.evidence == review.evidence)
        }) {
            findings.add(
                "stale-review",
                &review.subject,
                &review.version,
                "Review no longer matches evidence",
                review,
            )?;
        }
    }
    findings
        .items
        .sort_by_key(|item| (item.review.is_some(), item.severity != Severity::Error));
    let errors = findings
        .items
        .iter()
        .filter(|f| f.severity == Severity::Error && f.review.is_none())
        .count() as u64;
    Ok(ComplianceReport {
        version: 1,
        context: crate::config::load_json(&dir.join("build-context.json"))?,
        inventory,
        sources,
        licenses: distribution.into_iter().collect(),
        files: files.files.len() as u64,
        findings: findings.items.into(),
        policy,
        errors,
    })
}

struct Findings<'a> {
    policy: &'a ComplianceConfig,
    items: Vec<Finding>,
}

impl Findings<'_> {
    fn add(
        &mut self,
        code: &str,
        subject: &str,
        version: &str,
        detail: &str,
        evidence: &impl Serialize,
    ) -> BakeryResult<()> {
        let bytes = serde_json::to_vec(&(code, subject, version, detail, evidence))
            .whatever("unable to encode review evidence")?;
        let digest = hex::encode(Sha256::digest(bytes));
        let review = self
            .policy
            .reviews
            .iter()
            .flatten()
            .find(|r| {
                r.code == code
                    && r.subject == subject
                    && r.version == version
                    && r.evidence == digest
            })
            .cloned();
        let severity = self
            .policy
            .policy
            .as_ref()
            .and_then(|p| p.get(code))
            .copied()
            .unwrap_or(Severity::Warning);
        self.items.push(Finding {
            code: code.into(),
            subject: subject.into(),
            version: version.into(),
            detail: detail.into(),
            evidence: digest.into(),
            severity,
            review,
        });
        Ok(())
    }
}

fn validate(policy: &ComplianceConfig) -> BakeryResult<()> {
    for code in policy.policy.iter().flat_map(|m| m.keys()) {
        if !CODES.contains(&code.as_str()) {
            bail!("unknown policy code {code}");
        }
    }
    let mut seen = BTreeSet::new();
    for review in policy.reviews.iter().flatten() {
        if !seen.insert(&review.evidence) {
            bail!("duplicate review for {}", review.subject);
        }
        if !CODES.contains(&review.code.as_str()) {
            bail!("unknown reviewed finding {}", review.code);
        }
        if review.license.is_some() && review.code != "unknown-license" {
            bail!("only unknown-license reviews accept a license conclusion");
        }
        if review.reason.trim().is_empty() {
            bail!("review requires a reason");
        }
        if let Some(license) = &review.license {
            spdx::Expression::parse(license).whatever("invalid reviewed license")?;
        }
    }
    Ok(())
}

fn check_components(
    findings: &mut Findings,
    inventory: &Inventory,
    licenses: &LicenseReport,
    sources: &SourceManifest,
    files: &FileInventory,
) -> BakeryResult<BTreeMap<Str, u64>> {
    let mut owned = BTreeMap::<&Str, Vec<_>>::new();
    for file in &files.files {
        for owner in &file.owners {
            owned.entry(owner).or_default().push(file);
        }
    }
    let mut distribution = BTreeMap::<Str, u64>::new();
    let digest = if inventory.conflicts.is_empty() {
        String::new()
    } else {
        let bytes = serde_json::to_vec(&inventory.components)
            .whatever("unable to encode conflicting evidence")?;
        hex::encode(Sha256::digest(bytes))
    };
    for conflict in &inventory.conflicts {
        findings.add(
            "conflict",
            conflict,
            "",
            "Inconsistent component metadata",
            &(conflict, &digest),
        )?;
    }
    for entry in &inventory.components {
        let c = &entry.component;
        let license = licenses.packages.iter().find(|p| {
            p.name == c.name
                && p.version == c.version
                && c.architecture.as_ref().is_none_or(|a| a == &p.architecture)
        });
        let linked: Vec<_> = sources
            .sources
            .iter()
            .filter(|s| entry.source_ids.contains(&s.id))
            .collect();
        let fingerprint = serde_json::to_vec(&(owned.get(&c.name), linked))
            .whatever("unable to encode component evidence")?;
        let evidence = (entry, license, hex::encode(Sha256::digest(fingerprint)));
        if entry.origin.is_empty() || entry.origin == "syft" {
            findings.add(
                "missing-origin",
                &c.name,
                &c.version,
                "No build declaration or package origin",
                &evidence,
            )?;
        }
        let mut expression = license
            .and_then(|l| l.conclusion.as_deref())
            .or(c.license.as_deref());
        if expression.is_none() {
            if let Some(l) = license.filter(|l| !l.paragraphs.is_empty()) {
                let labels: BTreeSet<_> = l.paragraphs.iter().map(|p| p.spdx.as_deref()).collect();
                if labels.len() == 1 {
                    expression = labels.into_iter().next().flatten();
                }
            }
        }
        let mut label = expression.unwrap_or("Unresolved").to_owned();
        if expression.is_none() {
            findings.add(
                "unknown-license",
                &c.name,
                &c.version,
                "No unambiguous license conclusion",
                &evidence,
            )?;
            if let Some(review) = findings
                .items
                .last()
                .and_then(|f| f.review.as_ref())
                .and_then(|r| r.license.as_ref())
            {
                label = review.to_string();
            }
        }
        *distribution.entry(label.into()).or_default() += 1;
        if !license.is_some_and(|l| {
            l.missing.is_empty()
                && l.notice
                    .as_ref()
                    .is_some_and(|text| !text.trim().is_empty())
        }) {
            findings.add(
                "missing-notice",
                &c.name,
                &c.version,
                "Missing notice or referenced license text",
                &evidence,
            )?;
        }
        if entry.source_ids.is_empty() {
            findings.add(
                "missing-source",
                &c.name,
                &c.version,
                "No corresponding source identified",
                &evidence,
            )?;
        }
        for id in &entry.source_ids {
            match sources
                .sources
                .iter()
                .find(|s| &s.id == id)
                .map(|s| &s.content)
            {
                Some(SourceContent::Included(_)) => (),
                Some(SourceContent::Exempt(exemption)) => findings.add(
                    "source-exemption",
                    &c.name,
                    &c.version,
                    &format!("{} {}: {}", id.name, id.version, exemption.reason),
                    &(&evidence, exemption),
                )?,
                None => findings.add(
                    "missing-source",
                    &c.name,
                    &c.version,
                    &format!("Missing {} {}", id.name, id.version),
                    &evidence,
                )?,
            }
        }
    }
    Ok(distribution)
}

fn check_sboms(findings: &mut Findings, inventory: &Inventory, dir: &Path) -> BakeryResult<()> {
    for (prefix, excluded) in [
        ("sbom", Distribution::Bundle),
        ("bundle", Distribution::Image),
    ] {
        for format in ["cdx", "spdx"] {
            let filename = format!("{prefix}.{format}.json");
            let mut packages = import::read(&dir.join(&filename))?;
            let mut seen = BTreeSet::new();
            packages.retain(|p| {
                seen.insert((
                    p.name.clone(),
                    p.version.clone(),
                    p.purl.clone(),
                    p.architecture.clone(),
                ))
            });
            for entry in &inventory.components {
                let c = &entry.component;
                if c.distribution == Some(excluded) {
                    continue;
                }
                let expected = Identity::entry(entry);
                let mut matching = packages.iter().enumerate().filter(|(_, package)| {
                    let id = Identity {
                        name: &package.name,
                        version: &package.version,
                        architecture: package.architecture.as_deref(),
                        purl: package.purl.as_deref(),
                        debian: false,
                    };
                    expected.matches(id)
                        && expected.architecture == id.architecture
                        && expected.purl == id.purl
                });
                if let Some((index, _)) = matching.next().filter(|_| matching.next().is_none()) {
                    packages.swap_remove(index);
                } else {
                    findings.add("missing-sbom", &c.name, &c.version, &filename, entry)?;
                }
            }
            for extra in packages {
                findings.add(
                    "unexpected-sbom",
                    &extra.name,
                    &extra.version,
                    &filename,
                    &extra,
                )?;
            }
        }
    }
    Ok(())
}

fn check_files(
    findings: &mut Findings,
    files: &FileInventory,
    inventory: &Inventory,
) -> BakeryResult<()> {
    let mut identities = BTreeMap::<&Str, Vec<_>>::new();
    for entry in &inventory.components {
        let c = &entry.component;
        identities
            .entry(&c.name)
            .or_default()
            .push((&c.version, &c.architecture, &c.purl));
    }
    let owners_for = |names: &[Str]| {
        names
            .iter()
            .filter_map(|name| identities.get(name))
            .collect::<Vec<_>>()
    };
    for file in &files.missing {
        let owners = owners_for(&file.owners);
        let detail = format!(
            "Missing from {}. Claimed by {}",
            file.tree,
            file.owners.join(", ")
        );
        findings.add("missing-file", &file.path, "", &detail, &(file, owners))?;
    }
    for file in &files.files {
        let path = file.path.as_str();
        let version = file.sha256.as_deref().unwrap_or("");
        let owners = file.owners.join(", ");
        let evidence = (file, owners_for(&file.owners));
        if file.owners.is_empty() {
            if file.tree != "rootfs" || path.contains("/firmware/") || path.starts_with("/boot/") {
                findings.add(
                    "unowned-firmware",
                    path,
                    version,
                    "No owner for boot or firmware file",
                    &evidence,
                )?;
            } else if file.target.is_none()
                && (file.mode & 0o111 != 0 || path.ends_with(".so") || path.contains(".so."))
            {
                findings.add(
                    "unowned-executable",
                    path,
                    version,
                    "No owner for executable or library",
                    &evidence,
                )?;
            }
        }
        if file.owners.len() > 1 {
            findings.add("multiple-owners", path, version, &owners, &evidence)?;
        }
        if file.modified == Some(true) {
            findings.add("modified-file", path, version, &owners, &evidence)?;
        } else if file.modified.is_none() && file.target.is_none() && !file.owners.is_empty() {
            findings.add(
                "unverified-file",
                path,
                version,
                "No independent package checksum",
                &evidence,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::components::{Component, Entry};

    /// An extra package must not satisfy the missing architecture, in either format.
    #[test]
    fn multiarch_sboms() {
        let dir = tempfile::tempdir().unwrap();
        let mut inventory = Inventory::new(1, Default::default(), Default::default());
        for arch in ["amd64", "armhf"] {
            let mut c = Component::new("lib", "1");
            c.architecture = Some(arch.into());
            c.purl = Some(format!("pkg:deb/debian/lib@1?arch={arch}").into());
            inventory.components.push(Entry::new(
                c,
                "dpkg",
                Default::default(),
                Default::default(),
            ));
        }
        let mut custom = Component::new("custom", "1");
        custom.architecture = Some("armhf".into());
        inventory.components.push(Entry::new(
            custom,
            "recipe",
            Default::default(),
            Default::default(),
        ));
        for prefix in ["sbom", "bundle"] {
            fs::write(dir.path().join(format!("{prefix}.cdx.json")),r#"{"bomFormat":"CycloneDX","components":[
                {"type":"library","name":"lib","version":"1","purl":"pkg:deb/debian/lib@1?arch=amd64"},
                {"type":"library","name":"lib","version":"1","purl":"pkg:deb/debian/lib@1?arch=amd64"},
                {"type":"library","name":"custom","version":"1","properties":[{"name":"rugix:architecture","value":"armhf"}]},
                {"type":"library","name":"other","version":"1"}]}"#).unwrap();
            fs::write(dir.path().join(format!("{prefix}.spdx.json")),r#"{"spdxVersion":"SPDX-2.3","packages":[
                {"name":"lib","versionInfo":"1","externalRefs":[{"referenceType":"purl","referenceLocator":"pkg:deb/debian/lib@1?arch=amd64"}]},
                {"name":"custom","versionInfo":"1","externalRefs":[{"referenceType":"rugix-architecture","referenceLocator":"armhf"}]},
                {"name":"other","versionInfo":"1"}]}"#).unwrap();
        }
        let policy = ComplianceConfig::default();
        let mut findings = Findings {
            policy: &policy,
            items: Vec::new(),
        };
        check_sboms(&mut findings, &inventory, dir.path()).unwrap();
        assert_eq!(findings.items.len(), 8);
        for pair in findings.items.chunks_exact(2) {
            assert_eq!(pair[0].code, "missing-sbom");
            assert_eq!(pair[1].code, "unexpected-sbom");
        }
    }
}
