//! Debian notices. Collect evidence while documentation is still installed, then
//! analyze only the versions left in the final dpkg database.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::{env, fs};

use reportify::{bail, ResultExt};
use sidex::types::{Map, Str};

use crate::config::licenses::{LicenseConfig, LicenseParagraph, LicenseReport, PackageLicense};
use crate::BakeryResult;

use super::sources::{control, packages};

const COMMON_LICENSES: &str = "/usr/share/common-licenses/";
const SNAPSHOT_FILENAME: &str = "debian-licenses.json";

pub fn execute() -> BakeryResult<()> {
    let inputs = Path::new("/run/rugix/bakery/work/inputs");
    let outputs = Path::new("/run/rugix/bakery/work/outputs");
    let config = crate::config::load_config_or_json(&inputs.join("config"))?;
    let mut report = collect_report(&inputs.join("rootfs"), &inputs.join("evidence"), &config)?;
    for entry in super::inventory::collect(inputs)?.components {
        let c = entry.component;
        let arch = c.architecture.unwrap_or_else(|| "unknown".into());
        let existing = report
            .packages
            .iter_mut()
            .find(|p| p.name == c.name && p.version == c.version && p.architecture == arch);
        if let Some(package) = existing {
            if package.conclusion.is_none() {
                package.conclusion = c.license;
            }
            if let Some(text) = c.notice {
                package.notice = Some(match package.notice.take() {
                    Some(original) => format!("{original}\n\n{text}").into(),
                    None => text,
                });
            }
        } else {
            report.packages.push(PackageLicense {
                name: c.name,
                version: c.version,
                architecture: arch,
                notice: c.notice,
                conclusion: c.license,
                paragraphs: Default::default(),
                missing: Default::default(),
            });
        }
    }
    write_report(&outputs.join("licenses.json"), &report)?;
    fs::write(outputs.join("notices.txt"), render_notices(&report))
        .whatever("unable to write notices")
}

/// Save a snapshot outside the root filesystem for a later minimization step.
pub fn save() -> BakeryResult<()> {
    let layer = PathBuf::from(
        env::var("RUGIX_LAYER_DIR").whatever("run rugix-build save-licenses in a recipe step")?,
    );
    let root = PathBuf::from(env::var("RUGIX_ROOT_DIR").whatever("missing root directory")?);
    let dir = layer.join("evidence");
    fs::create_dir_all(&dir).whatever("unable to create evidence directory")?;
    let report = collect_report(&root, &dir, &LicenseConfig::default())?;
    write_report(&dir.join(SNAPSHOT_FILENAME), &report)
}

fn write_report(path: &Path, report: &LicenseReport) -> BakeryResult<()> {
    fs::write(
        path,
        serde_json::to_vec_pretty(report).whatever("unable to encode license evidence")?,
    )
    .whatever("unable to write license evidence")
}

fn collect_report(
    root: &Path,
    evidence: &Path,
    config: &LicenseConfig,
) -> BakeryResult<LicenseReport> {
    validate_expressions(config)?;
    let saved = Snapshot::load(evidence)?;
    let mut report = LicenseReport::new(1, Default::default(), Default::default());
    for package in packages::installed(root)? {
        let path = format!("usr/share/doc/{}/copyright", package.name);
        let notice = read_license_text(root, &path)?.or_else(|| {
            saved
                .notices
                .get(&(
                    package.name.clone(),
                    package.architecture.clone(),
                    package.version.clone(),
                ))
                .cloned()
        });

        let conclusion = config
            .corrections
            .as_ref()
            .and_then(|m| m.get(&package.name))
            .cloned();
        let mut entry = PackageLicense {
            name: package.name,
            version: package.version,
            architecture: package.architecture,
            notice,
            missing: Default::default(),
            paragraphs: Default::default(),
            conclusion,
        };
        if let Some(text) = &entry.notice {
            entry.paragraphs = parse_dep5(text, config).into();
            for file in common_license_references(text) {
                if report.texts.contains_key(file) {
                    continue;
                }
                let path = format!("{COMMON_LICENSES}{file}");
                match read_license_text(root, &path)?.or_else(|| saved.texts.get(file).cloned()) {
                    Some(contents) => {
                        report.texts.insert(file.into(), contents);
                    }
                    None => entry.missing.push(file.into()),
                }
            }
        }
        report.packages.push(entry);
    }
    for name in config.corrections.iter().flat_map(|m| m.keys()) {
        if !report.packages.iter().any(|entry| &entry.name == name) {
            tracing::warn!("no package matches license correction {name:?}");
        }
    }
    Ok(report)
}

fn validate_expressions(config: &LicenseConfig) -> BakeryResult<()> {
    for map in [&config.mappings, &config.corrections]
        .into_iter()
        .flatten()
    {
        for value in map.values() {
            spdx::Expression::parse(value)
                .whatever_with(|_| format!("invalid SPDX expression {value:?}"))?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Snapshot {
    notices: BTreeMap<(Str, Str, Str), Str>,
    texts: Map<Str, Str>,
}

impl Snapshot {
    fn load(evidence: &Path) -> BakeryResult<Self> {
        let Some(snapshot) = read_optional_utf8(evidence, SNAPSHOT_FILENAME)? else {
            return Ok(Self::default());
        };
        let saved: LicenseReport =
            serde_json::from_str(&snapshot).whatever("invalid saved notices")?;
        if saved.version != 1 {
            bail!("unsupported license snapshot version {}", saved.version);
        }
        let mut notices = BTreeMap::new();
        for entry in saved.packages {
            if let Some(text) = entry.notice {
                notices.insert((entry.name, entry.architecture, entry.version), text);
            }
        }
        Ok(Self {
            notices,
            texts: saved.texts,
        })
    }
}

fn read_license_text(root: &Path, path: &str) -> BakeryResult<Option<Str>> {
    Ok(read_optional_utf8(root, path)?.filter(|s| !s.trim().is_empty()))
}

fn read_optional_utf8(root: &Path, path: &str) -> BakeryResult<Option<Str>> {
    let file = match packages::resolve(root, path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).whatever_with(|_| format!("unable to resolve {path:?}")),
    };
    if !fs::metadata(&file)
        .whatever_with(|_| format!("unable to inspect {path:?}"))?
        .is_file()
    {
        bail!("expected a regular file at {path:?}");
    }
    let text =
        fs::read_to_string(file).whatever_with(|_| format!("unable to read {path:?} as UTF-8"))?;
    Ok(Some(text.into()))
}

/// References may occur in prose, including old, non-DEP-5 documents.
fn common_license_references(text: &str) -> BTreeSet<&str> {
    text.split(COMMON_LICENSES)
        .skip(1)
        .map(|tail| {
            tail.split(|c: char| !c.is_ascii_alphanumeric() && !"-+._".contains(c))
                .next()
                .expect("split always yields a first item")
                .trim_end_matches('.')
        })
        .filter(|file| !file.is_empty())
        .collect()
}

fn parse_dep5(text: &str, config: &LicenseConfig) -> Vec<LicenseParagraph> {
    let normalized = text
        .lines()
        .map(|line| if line.trim().is_empty() { "" } else { line })
        .collect::<Vec<_>>()
        .join("\n");
    let mut paragraphs = control::paragraphs(&normalized).peekable();
    if !paragraphs
        .peek()
        .and_then(|p| p.get("format"))
        .is_some_and(|v| v.contains("copyright-format/1.0"))
    {
        return Vec::new();
    }
    paragraphs
        .filter_map(|fields| {
            let files = fields.get("files");
            let label = fields
                .get("license")
                .and_then(|l| l.lines().next())
                .filter(|l| !l.is_empty());
            if files.is_none() && label.is_none() && fields.get("copyright").is_none() {
                return None;
            }
            Some(LicenseParagraph {
                files: files.map(Into::into),
                copyright: fields.get("copyright").map(Into::into),
                label: label.map(Into::into),
                spdx: label.and_then(|label| resolve_spdx(label, config)),
            })
        })
        .collect()
}

fn resolve_spdx(label: &str, config: &LicenseConfig) -> Option<Str> {
    if let Some(value) = config.mappings.as_ref().and_then(|m| m.get(label)) {
        return Some(value.clone());
    }
    let expression = label
        .split_whitespace()
        .map(|word| {
            if let Some(value) = config.mappings.as_ref().and_then(|m| m.get(word)) {
                return format!("({value})");
            }
            match word {
                "or" => "OR",
                "and" => "AND",
                "BSD-2-clause" => "BSD-2-Clause",
                "BSD-3-clause" => "BSD-3-Clause",
                "GPL-1" => "GPL-1.0-only",
                "GPL-1+" => "GPL-1.0-or-later",
                "LGPL-2" => "LGPL-2.0-only",
                "LGPL-2+" => "LGPL-2.0-or-later",
                "Expat" => "MIT",
                "GPL-2" => "GPL-2.0-only",
                "GPL-2+" => "GPL-2.0-or-later",
                "GPL-3" => "GPL-3.0-only",
                "GPL-3+" => "GPL-3.0-or-later",
                "LGPL-2.1" => "LGPL-2.1-only",
                "LGPL-2.1+" => "LGPL-2.1-or-later",
                "LGPL-3" => "LGPL-3.0-only",
                "LGPL-3+" => "LGPL-3.0-or-later",
                other => other,
            }
            .to_owned()
        })
        .collect::<Vec<_>>()
        .join(" ");
    spdx::Expression::parse(&expression)
        .ok()
        .map(|_| expression.into())
}

pub(crate) fn render_notices(report: &LicenseReport) -> String {
    let mut output = String::new();
    for package in &report.packages {
        let title = format!(
            "{} {} ({})",
            package.name, package.version, package.architecture
        );
        output.push_str(&format!(
            "=== {title} ===\n\n{}\n\n",
            package
                .notice
                .as_deref()
                .unwrap_or("[Missing copyright file]")
        ));
        for name in &package.missing {
            output.push_str(&format!("[Missing common license {name}]\n\n"));
        }
    }
    for (name, text) in report.texts.iter().collect::<BTreeMap<_, _>>() {
        output.push_str(&format!("=== {COMMON_LICENSES}{name} ===\n\n{text}\n\n"));
    }
    output
}
