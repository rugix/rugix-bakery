//! Installed Debian packages and the locations of their exact sources.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use reportify::{bail, whatever, ResultExt};
use rugix_fs::mount::Mounted;
use serde::Deserialize;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use url::Url;

use crate::config::sources::{InstalledPackage, SourceId, SourceKind};
use crate::BakeryResult;

use super::super::{command, output};
use super::control::{join_url, paragraphs, Paragraph};
use super::download::{Downloader, RemoteFile};

/// Source package of the Rugix packages, which are only published on GitHub.
const RUGIX_SOURCE: &str = "rugix-debian";

/// Read the packages installed in a root filesystem from its dpkg database.
pub fn installed(rootfs: &Path) -> BakeryResult<Vec<InstalledPackage>> {
    let status = fs::read_to_string(rootfs.join("var/lib/dpkg/status"))
        .whatever("unable to read the dpkg database of the root filesystem")?;
    let mut packages = Vec::new();
    for paragraph in paragraphs(&status) {
        let Some(name) = paragraph.get("package") else {
            continue;
        };
        let state = paragraph.require("status")?;
        if state.ends_with(" not-installed") || state.ends_with(" config-files") {
            continue;
        }
        packages.push(InstalledPackage {
            name: name.into(),
            version: paragraph.require("version")?.into(),
            architecture: paragraph.require("architecture")?.into(),
            sources: package_sources(name, &paragraph)
                .whatever_with(|_| format!("unable to determine sources of package {name:?}"))?
                .into_iter()
                .collect(),
        });
    }
    packages.sort_by(|left, right| {
        (&left.name, &left.architecture).cmp(&(&right.name, &right.architecture))
    });
    Ok(packages)
}

/// Sources of a package, including those of code that it incorporates.
///
/// For example, the source package of a signed Debian kernel only contains signatures.
/// `Built-Using` refers to the source of the kernel itself.
fn package_sources(name: &str, paragraph: &Paragraph) -> BakeryResult<BTreeSet<SourceId>> {
    let version = paragraph.require("version")?;
    let source = paragraph.get("source").unwrap_or(name);
    let mut sources = BTreeSet::from([match source.split_once(" (") {
        Some((name, version)) => source_id(name, version.trim_end_matches(')')),
        None => source_id(source, version),
    }]);
    // Rust packages in Debian 12 (Bookworm) use `X-Cargo-Built-Using`.
    for field in ["built-using", "static-built-using", "x-cargo-built-using"] {
        for entry in paragraph
            .get(field)
            .into_iter()
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
        {
            let (name, version) = entry
                .strip_suffix(')')
                .and_then(|entry| entry.split_once(" (= "))
                .ok_or_else(|| whatever!("invalid entry {entry:?} in field {field:?}"))?;
            sources.insert(source_id(name, version));
        }
    }
    Ok(sources)
}

fn source_id(name: &str, version: &str) -> SourceId {
    SourceId {
        kind: SourceKind::Debian,
        name: name.into(),
        version: version.into(),
    }
}

/// Locations of source packages.
pub struct PackageSources<'a> {
    downloader: &'a Downloader,
    /// Files listed in the source indexes of the APT sources.
    indexed: BTreeMap<SourceId, Vec<RemoteFile>>,
    /// Pool directories of indexed source packages with the same name.
    directories: BTreeMap<String, BTreeSet<Url>>,
}

impl<'a> PackageSources<'a> {
    /// Load the source indexes of the APT sources configured in a root filesystem.
    pub fn load(
        rootfs: &Path,
        workspace: &Path,
        required: &[SourceId],
        downloader: &'a Downloader,
    ) -> BakeryResult<Self> {
        let names: BTreeSet<&str> = required.iter().map(|id| id.name.as_str()).collect();
        let mut indexed = BTreeMap::new();
        let mut directories = BTreeMap::<_, BTreeSet<_>>::new();
        for (repository, index) in update_indexes(rootfs, workspace)? {
            for paragraph in paragraphs(&index) {
                let Some(name) = paragraph.get("package").filter(|name| names.contains(name))
                else {
                    continue;
                };
                let directory = join_url(&repository, paragraph.require("directory")?)?;
                indexed.insert(
                    source_id(name, paragraph.require("version")?),
                    paragraph.files(&directory)?,
                );
                directories
                    .entry(name.to_owned())
                    .or_default()
                    .insert(directory);
            }
        }
        Ok(Self {
            downloader,
            indexed,
            directories,
        })
    }

    /// Find the files of a source package, which must match its exact version.
    ///
    /// Archives drop superseded versions from their indexes. Those of Debian remain
    /// available as snapshots, and other archives often keep the files in their pool.
    pub fn find(&self, id: &SourceId) -> BakeryResult<Option<Vec<RemoteFile>>> {
        if let Some(files) = self.indexed.get(id) {
            return Ok(Some(files.clone()));
        }
        if let Some(files) = self.find_snapshot(id)? {
            return Ok(Some(files));
        }
        let mut directories: Vec<_> = self
            .directories
            .get(id.name.as_str())
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        if id.name == RUGIX_SOURCE {
            let tag = id.version.replace('~', "-");
            directories.push(
                format!("https://github.com/rugix/rugix/releases/download/v{tag}")
                    .parse::<Url>()
                    .whatever("invalid Rugix version")?,
            );
        }
        for mut directory in directories {
            // No signed index covers these files, so their transport must be secure.
            if directory.scheme() == "http" {
                directory
                    .set_scheme("https")
                    .expect("HTTP URLs can be converted to HTTPS");
            }
            if directory.scheme() != "https" {
                continue;
            }
            let name = dsc_name(id);
            let url = join_url(&directory, &name)?;
            if let Some(dsc) = self.downloader.get(&url)? {
                let mut files = dsc_files(id, &dsc, &directory)?;
                files.push(RemoteFile::with_url(&name, url, &sha256(&dsc))?);
                return Ok(Some(files));
            }
        }
        Ok(None)
    }

    /// Find a source package in the archives of snapshot.debian.org.
    fn find_snapshot(&self, id: &SourceId) -> BakeryResult<Option<Vec<RemoteFile>>> {
        #[derive(Deserialize)]
        struct SourceFiles {
            /// Occurrences of files by SHA-1 digest.
            fileinfo: BTreeMap<String, Vec<FileInfo>>,
        }
        #[derive(Deserialize)]
        struct FileInfo {
            name: String,
        }

        let base: Url = "https://snapshot.debian.org/"
            .parse()
            .expect("base URL is valid");
        let url = join_url(
            &base,
            &format!("mr/package/{}/{}/srcfiles?fileinfo=1", id.name, id.version),
        )?;
        let Some(response) = self.downloader.get(&url)? else {
            return Ok(None);
        };
        let response: SourceFiles =
            serde_json::from_slice(&response).whatever("invalid response from Debian snapshot")?;
        let urls = response
            .fileinfo
            .iter()
            .flat_map(|(digest, files)| files.iter().map(move |file| (&file.name, digest)))
            .map(|(name, digest)| Ok((name.as_str(), join_url(&base, &format!("file/{digest}"))?)))
            .collect::<BakeryResult<BTreeMap<_, _>>>()?;
        let name = dsc_name(id);
        let Some(url) = urls.get(name.as_str()) else {
            return Ok(None);
        };
        let dsc = self
            .downloader
            .get(url)?
            .ok_or_else(|| whatever!("Debian snapshot does not provide {url}"))?;
        if !url.path().ends_with(&hex::encode(Sha1::digest(&dsc))) {
            bail!("Debian snapshot returned an invalid file for {url}");
        }
        let mut files = dsc_files(id, &dsc, &base)?;
        for file in &mut files {
            file.url = urls
                .get(file.name.as_str())
                .ok_or_else(|| whatever!("Debian snapshot does not list {:?}", file.name))?
                .clone();
        }
        files.push(RemoteFile::with_url(&name, url.clone(), &sha256(&dsc))?);
        Ok(Some(files))
    }
}

/// Download the source indexes of a root filesystem's APT sources and verify them.
///
/// Returns the URL of the repository together with each index. Unavailable repositories
/// are skipped, as their packages may have other known locations.
fn update_indexes(rootfs: &Path, workspace: &Path) -> BakeryResult<Vec<(Url, String)>> {
    let config = workspace.join("config");
    crate::utils::fs::copy_recursive(rootfs.join("etc/apt"), &config)
        .whatever("unable to copy the APT configuration of the root filesystem")?;
    // Options and hooks of the target system must not affect the build.
    for options in ["apt.conf", "apt.conf.d"] {
        super::super::run(command("rm").arg("-rf").arg(config.join(options)))?;
    }
    fs::create_dir(config.join("apt.conf.d")).whatever("unable to create APT directory")?;
    enable_sources(&config)?;
    for directory in ["state/lists/partial", "cache/archives/partial"] {
        fs::create_dir_all(workspace.join(directory)).whatever("unable to create APT directory")?;
    }

    // Repositories refer to their keys with absolute paths.
    let _config = Mounted::bind(&config, "/etc/apt").whatever("unable to mount APT sources")?;
    let keyrings = Path::new("usr/share/keyrings");
    let _keyrings = rootfs
        .join(keyrings)
        .is_dir()
        .then(|| Mounted::bind(rootfs.join(keyrings), Path::new("/").join(keyrings)))
        .transpose()
        .whatever("unable to mount APT keyrings")?;

    let apt = || {
        let mut apt = command("apt-get");
        apt.arg("-o")
            .arg(format!("Dir::State={}", workspace.join("state").display()))
            .arg("-o")
            .arg(format!("Dir::Cache={}", workspace.join("cache").display()))
            .args([
                "-o",
                "APT::Sandbox::User=root",
                "-o",
                "Acquire::GzipIndexes=false",
                "-o",
                "Acquire::Languages=none",
                "-o",
                "Acquire::Retries=3",
                // Snapshots and archived releases have expired metadata and keys.
                "-o",
                "Acquire::Check-Valid-Until=false",
                "-o",
                "APT::Key::gpgvcommand=/usr/libexec/mmdebstrap/gpgvnoexpkeysig",
            ]);
        apt
    };
    let status = apt()
        .arg("update")
        .status()
        .whatever("unable to execute apt-get")?;
    if !status.success() {
        tracing::warn!("some APT sources are unavailable");
    }
    let targets = output(apt().args([
        "indextargets",
        "--format",
        "$(REPO_URI) $(FILENAME)",
        "Created-By: Sources",
    ]))?;
    String::from_utf8(targets.stdout)
        .whatever("invalid APT index targets")?
        .lines()
        .map(|target| {
            let (repository, path) = target
                .split_once(' ')
                .ok_or_else(|| whatever!("invalid APT index target {target:?}"))?;
            Ok((
                repository
                    .parse::<Url>()
                    .whatever("invalid APT repository URL")?,
                fs::read_to_string(path).whatever("unable to read APT source index")?,
            ))
        })
        .collect()
}

/// Replace binary packages by source packages in all APT sources.
fn enable_sources(config: &Path) -> BakeryResult<()> {
    let mut files = vec![config.join("sources.list")];
    let directory = config.join("sources.list.d");
    if directory.is_dir() {
        for entry in fs::read_dir(directory).whatever("unable to read APT sources")? {
            files.push(entry.whatever("unable to read APT source")?.path());
        }
    }
    for path in files.into_iter().filter(|path| path.is_file()) {
        let content = fs::read_to_string(&path).whatever("unable to read APT source")?;
        fs::write(path, source_entries(&content)).whatever("unable to write APT source")?;
    }
    Ok(())
}

/// Rewrite the entries of an APT source file in either of its formats.
fn source_entries(content: &str) -> String {
    content
        .lines()
        .map(|line| {
            if line.to_ascii_lowercase().starts_with("types:") {
                return "Types: deb-src\n".to_owned();
            }
            match line.trim_start().strip_prefix("deb") {
                Some(entry) if entry.starts_with([' ', '\t']) => format!("deb-src{entry}\n"),
                _ => format!("{line}\n"),
            }
        })
        .collect()
}

/// Read the files listed in the description of a source package.
fn dsc_files(id: &SourceId, dsc: &[u8], directory: &Url) -> BakeryResult<Vec<RemoteFile>> {
    let dsc = std::str::from_utf8(dsc).whatever("source package description is not UTF-8")?;
    let paragraph = paragraphs(dsc)
        .find(|paragraph| paragraph.get("source").is_some())
        .ok_or_else(|| whatever!("invalid description of source package {:?}", id.name))?;
    let found = source_id(paragraph.require("source")?, paragraph.require("version")?);
    if found != *id {
        bail!(
            "expected source package {} {} but found {} {}",
            id.name,
            id.version,
            found.name,
            found.version
        );
    }
    paragraph.files(directory)
}

/// File name of a source package description, which omits the epoch of the version.
fn dsc_name(id: &SourceId) -> String {
    let version = id
        .version
        .split_once(':')
        .map_or(id.version.as_str(), |(_, version)| version);
    format!("{}_{version}.dsc", id.name)
}

fn sha256(content: &[u8]) -> String {
    hex::encode(Sha256::digest(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Incorporated sources and explicit source versions are part of a package's sources.
    #[test]
    fn collect_package_sources() {
        let sources = |content: &str| {
            let paragraph = paragraphs(content).next().unwrap();
            package_sources("package", &paragraph).map(|sources| {
                sources
                    .into_iter()
                    .map(|id| format!("{} {}", id.name, id.version))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(sources("Version: 1:2-3").unwrap(), ["package 1:2-3"]);
        assert_eq!(
            sources(
                "Version: 6.12.122-1\nSource: linux-signed-amd64 (6.12.122+1)\n\
                 Built-Using: linux (= 6.12.122-1),\n other (= 1:2)"
            )
            .unwrap(),
            [
                "linux 6.12.122-1",
                "linux-signed-amd64 6.12.122+1",
                "other 1:2"
            ]
        );
        assert!(sources("Version: 1\nBuilt-Using: linux (>= 2)").is_err());
    }

    /// Both APT source formats switch to source packages and keep their options.
    #[test]
    fn convert_apt_sources() {
        assert_eq!(
            source_entries(
                "# deb comment\ndeb [signed-by=/k.gpg] http://a trixie main\ndeb-src http://b x y"
            ),
            "# deb comment\ndeb-src [signed-by=/k.gpg] http://a trixie main\ndeb-src http://b x y\n"
        );
        assert_eq!(
            source_entries("Types: deb\nURIs: http://a\nEnabled: no"),
            "Types: deb-src\nURIs: http://a\nEnabled: no\n"
        );
    }
}
