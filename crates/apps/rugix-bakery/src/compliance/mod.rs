//! Build and replay a release evidence check. Trust starts at the build manifest.
//! Reading a source archive never extracts files into the verification environment.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use reportify::{bail, whatever, ResultExt};
use serde::Serialize;

use crate::config::compliance::{ComplianceConfig, ComplianceReport};
use crate::config::inputs::BuildManifest;
use crate::config::sources::{SourceContent, SourceManifest};
use crate::{build, inputs, BakeryResult};

mod assess;
pub mod files;
mod html;

pub const EVIDENCE: [&str; 9] = [
    "components.json",
    "sources.tar",
    "licenses.json",
    "notices.txt",
    "files.json",
    "sbom.spdx.json",
    "sbom.cdx.json",
    "bundle.spdx.json",
    "bundle.cdx.json",
];

fn write_json(path: &Path, value: &impl Serialize) -> BakeryResult<()> {
    let file = File::create(path).whatever_with(|_| format!("unable to create {path:?}"))?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer_pretty(&mut writer, value).whatever("unable to write evidence")?;
    writer.flush().whatever("unable to flush evidence")
}

pub fn report() -> BakeryResult<()> {
    let inputs = Path::new("/run/rugix/bakery/work/inputs");
    let outputs = Path::new("/run/rugix/bakery/work/outputs");
    let policy: ComplianceConfig = crate::config::load_json(&inputs.join("policy"))?;
    let report = assess::assess(&inputs.join("evidence"), policy)?;
    write_json(&outputs.join("compliance.json"), &report)?;
    fs::write(outputs.join("compliance.html"), html::render(&report))
        .whatever("unable to write compliance report")
}

pub fn enforce(path: &Path) -> BakeryResult<()> {
    let report: ComplianceReport = crate::config::load_json(path)?;
    enforce_report(&report)
}

fn enforce_report(report: &ComplianceReport) -> BakeryResult<()> {
    if report.errors > 0 {
        bail!(
            "{} release policy errors. Review the published compliance report.",
            report.errors
        );
    }
    Ok(())
}

pub fn check_release(dir: &Path) -> BakeryResult<()> {
    let manifest: BuildManifest = crate::config::load_json(&dir.join("manifest.json"))?;
    if manifest.version != 1 {
        bail!("unsupported build manifest version");
    }
    for (name, digest) in &manifest.outputs {
        build::validate_publication_name(name)?;
        let path = dir.join(name.as_str());
        let meta = path
            .symlink_metadata()
            .whatever_with(|_| format!("missing release output {name}"))?;
        let actual = if meta.is_dir() {
            build::cache::publication_hash(&path)?
        } else if meta.is_file() {
            inputs::hash(&path)?
        } else {
            bail!("invalid release output {name}")
        };
        if actual != digest.as_str() {
            bail!("release digest mismatch for {name}");
        }
    }
    for name in EVIDENCE
        .into_iter()
        .chain(["build-context.json", "compliance.json"])
    {
        if !manifest.outputs.contains_key(name) {
            bail!("incomplete release. Missing {name} in the manifest");
        }
    }
    let path = dir.join("compliance.json");
    let saved: ComplianceReport = crate::config::load_json(&path)?;
    let checked = assess::assess(dir, saved.policy.clone())?;
    if checked.context.system != manifest.system
        || checked.context.architecture.as_str() != manifest.architecture
        || checked.context.source_date_epoch != manifest.source_date_epoch
    {
        bail!("release context differs from build manifest");
    }
    if serde_json::to_vec(&checked).whatever("unable to encode report")?
        != serde_json::to_vec(&saved).whatever("unable to encode saved report")?
    {
        bail!("compliance report differs from release evidence");
    }
    enforce_report(&saved)?;
    println!(
        "Verified {} outputs for {}. Review {} findings in compliance.json.",
        manifest.outputs.len(),
        manifest.system,
        checked.findings.len()
    );
    Ok(())
}

fn verify_source_archive(path: &Path) -> BakeryResult<SourceManifest> {
    let mut archive = tar::Archive::new(File::open(path).whatever("unable to open sources.tar")?);
    let mut manifest: Option<SourceManifest> = None;
    let mut files = BTreeMap::new();
    for entry in archive.entries().whatever("invalid source archive")? {
        let mut entry = entry.whatever("invalid archive entry")?;
        if entry.header().entry_type().is_dir() {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            bail!("unexpected non-file in source archive");
        }
        let path = entry.path().whatever("invalid archive path")?;
        let name = path
            .strip_prefix(".")
            .unwrap_or(&path)
            .to_str()
            .ok_or_else(|| whatever!("invalid source file name"))?
            .to_owned();
        if name == "manifest.json" {
            if manifest.is_some() {
                bail!("duplicate source manifest");
            }
            manifest = Some(serde_json::from_reader(entry).whatever("invalid source manifest")?);
        } else {
            let size = entry.size();
            let hash = hex::encode(crate::utils::fs::digest(&mut entry)?);
            if files.insert(name, (size, hash)).is_some() {
                bail!("duplicate source file in archive");
            }
        }
    }
    let manifest = manifest.ok_or_else(|| whatever!("missing source manifest"))?;
    for source in &manifest.sources {
        if let SourceContent::Included(included) = &source.content {
            if included.files.is_empty() {
                bail!("empty source entry for {}", source.id.name);
            }
            for file in &included.files {
                if files.remove(file.path.as_str()) != Some((file.size, file.sha256.to_string())) {
                    bail!("missing or changed source file {}", file.path);
                }
            }
        }
    }
    if !files.is_empty() {
        bail!("unlisted files in source archive");
    }
    Ok(manifest)
}
