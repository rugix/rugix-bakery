//! Installed Debian packages and the locations of their exact sources.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::{io, iter};

use nix::fcntl::{self, OFlag, OpenHow, ResolveFlag};
use reportify::{bail, whatever, ResultExt};
use rugix_fs::mount::Mounted;
use serde::Deserialize;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tracing::warn;
use url::Url;

use crate::config::sources::{InstalledPackage, SourceId, SourceKind};
use crate::BakeryResult;

use super::super::command;
use super::control::{join_url, paragraphs, Paragraph};
use super::download::{public_url, redact_urls, Downloader, RemoteFile};

/// Source package of the Rugix packages, which are only published on GitHub.
pub const RUGIX_SOURCE: &str = "rugix-debian";

/// Read the packages installed in a root filesystem from its dpkg database.
pub fn installed(rootfs: &Path) -> BakeryResult<Vec<InstalledPackage>> {
    let path = match resolve(rootfs, "var/lib/dpkg/status") {
        Ok(path) => path,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && matches!(resolve(rootfs,"var/lib/dpkg"),Err(e) if e.kind()==io::ErrorKind::NotFound) =>
        {
            return Ok(Vec::new())
        }
        Err(error) => return Err(error).whatever("unable to locate dpkg database"),
    };
    let status =
        fs::read(path).whatever("unable to read the dpkg database of the root filesystem")?;
    let mut packages = Vec::new();
    // Descriptions of old packages may use other encodings than UTF-8.
    for paragraph in paragraphs(&String::from_utf8_lossy(&status)) {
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
            sources: package_sources(name, &paragraph)?.into_iter().collect(),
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
            // Without an exact version, the source counts as missing and needs an exemption.
            let (name, version) = entry
                .strip_suffix(')')
                .and_then(|entry| entry.split_once(" (= "))
                .unwrap_or_else(|| {
                    let name = entry.split([' ', '(']).next().unwrap_or(entry);
                    (name, "unspecified")
                });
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

/// Check that a source package has all files that its description lists.
///
/// Otherwise, an incomplete index could lead to a source package that cannot be unpacked.
pub fn check_complete(id: &SourceId, files: &[RemoteFile], dsc: &[u8]) -> BakeryResult<()> {
    let contents = contents(files);
    for file in dsc_files(id, dsc, &files[0].url)? {
        if contents.get(file.name.as_str()) != Some(&file.sha256.as_str()) {
            bail!(
                "source package {} {} does not contain {:?} from its description",
                id.name,
                id.version,
                file.name
            );
        }
    }
    Ok(())
}

/// Locations of source packages.
pub struct PackageSources<'a> {
    downloader: &'a Downloader,
    /// Files listed in the source indexes of the APT sources, by repository.
    indexed: BTreeMap<SourceId, Vec<Vec<RemoteFile>>>,
    /// Pool directories of indexed source packages with the same name.
    directories: BTreeMap<String, BTreeSet<Url>>,
}

impl<'a> PackageSources<'a> {
    /// Load the source indexes of the APT sources configured in a root filesystem.
    pub fn load(
        rootfs: &Path,
        workspace: &Path,
        required: &BTreeSet<SourceId>,
        downloader: &'a Downloader,
    ) -> BakeryResult<Self> {
        let names: BTreeSet<&str> = required.iter().map(|id| id.name.as_str()).collect();
        let mut indexed = BTreeMap::<_, Vec<Vec<RemoteFile>>>::new();
        let mut directories = BTreeMap::<_, BTreeSet<_>>::new();
        let indexes = if required.is_empty() {
            Vec::new()
        } else {
            update_indexes(rootfs, workspace)?
        };
        for (repository, index) in indexes {
            for paragraph in paragraphs(&index) {
                let Some(name) = paragraph.get("package").filter(|name| names.contains(name))
                else {
                    continue;
                };
                let directory = join_url(&repository, paragraph.require("directory")?)?;
                let version = paragraph.require("version")?;
                let id = source_id(name, version);
                if required.contains(&id) {
                    let files = paragraph.files(&directory)?;
                    let repositories = indexed.entry(id).or_default();
                    if let Some(other) = repositories.first() {
                        if contents(other) != contents(&files) {
                            bail!(
                                "{} and {} provide different sources for {name} {version}",
                                public_url(&other[0].url),
                                public_url(&files[0].url),
                            );
                        }
                    }
                    repositories.push(files);
                }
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

    /// Search the files of a source package, starting with the preferred location.
    ///
    /// Archives drop superseded versions from their indexes, and those of unsupported
    /// releases may list files that they have deleted. Debian keeps all versions as
    /// snapshots, and other archives often keep the files in their pool.
    ///
    /// Returns an error if a location cannot be checked, as the source is not known to be
    /// missing then. Pools are an exception because they may not support HTTPS.
    pub fn search<'b>(
        &'b self,
        id: &'b SourceId,
    ) -> Box<dyn Iterator<Item = BakeryResult<Vec<RemoteFile>>> + 'b> {
        if id.name == RUGIX_SOURCE {
            return Box::new(iter::once_with(|| self.find_rugix(id)).filter_map(Result::transpose));
        }
        let indexed = self.indexed.get(id).map(Vec::as_slice).unwrap_or_default();
        let pools = self.directories.get(&id.name[..]).into_iter().flatten();
        let pools = pools.map(|directory| {
            let mut directory = directory.clone();
            if directory.scheme() == "http" {
                directory
                    .set_scheme("https")
                    .expect("HTTP URLs can be converted to HTTPS");
            }
            Ok(self.find_unsigned(id, &directory).unwrap_or_else(|error| {
                warn!(?error, "unable to search {}", public_url(&directory));
                None
            }))
        });
        let others = iter::once_with(|| self.find_snapshot(id))
            .chain(pools)
            .filter_map(Result::transpose)
            .filter(|files| match (files, indexed.first()) {
                (Ok(files), Some(indexed)) => contents(files) == contents(indexed),
                _ => true,
            });
        Box::new(indexed.iter().cloned().map(Ok).chain(others))
    }

    /// Find a source package in a directory without a signed index.
    ///
    /// The transport authenticates the description of the source package, which contains
    /// the digests of the other files.
    fn find_unsigned(
        &self,
        id: &SourceId,
        directory: &Url,
    ) -> BakeryResult<Option<Vec<RemoteFile>>> {
        let name = dsc_name(id);
        let url = join_url(directory, &name)?;
        let Some(dsc) = self.downloader.get(&url)? else {
            return Ok(None);
        };
        let mut files = dsc_files(id, &dsc, directory)?;
        files.push(RemoteFile::with_url(&name, url, &sha256(&dsc))?);
        Ok(Some(files))
    }

    /// Find the source of a Rugix release.
    ///
    /// The Debian source package of Rugix only contains packaging metadata.
    fn find_rugix(&self, id: &SourceId) -> BakeryResult<Option<Vec<RemoteFile>>> {
        let tag = format!("v{}", id.version.replace(['~', '+'], "-"));
        let repository: Url = "https://github.com/rugix/rugix"
            .parse()
            .expect("repository URL is valid");
        let release = join_url(&repository, &format!("releases/download/{tag}"))?;
        let url = join_url(&repository, &format!("archive/refs/tags/{tag}.tar.gz"))?;
        let (Some(mut files), Some(source)) = (
            self.find_unsigned(id, &release)?,
            self.downloader.get(&url)?,
        ) else {
            return Ok(None);
        };
        files.push(RemoteFile::with_url(
            &format!("rugix-{tag}.tar.gz"),
            url,
            &sha256(&source),
        )?);
        Ok(Some(files))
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
        let Some(dsc) = self.downloader.get(url)? else {
            return Ok(None);
        };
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

/// Download the source indexes of a root filesystem's APT sources.
///
/// APT verifies them according to the options of the sources. Returns the URL of the
/// repository together with each index. Unavailable repositories are skipped, as their
/// packages may have other known locations.
fn update_indexes(rootfs: &Path, workspace: &Path) -> BakeryResult<Vec<(Url, String)>> {
    let config = workspace.join("config");
    stage_config(rootfs, &config)?;
    for directory in ["state/lists/partial", "cache/archives/partial"] {
        fs::create_dir_all(workspace.join(directory)).whatever("unable to create APT directory")?;
    }

    // Repositories refer to their keys with absolute paths.
    let _config = Mounted::bind(&config, "/etc/apt").whatever("unable to mount APT sources")?;
    let _keyrings = resolve(rootfs, "usr/share/keyrings")
        .ok()
        .map(|keyrings| Mounted::bind(keyrings, "/usr/share/keyrings"))
        .transpose()
        .whatever("unable to mount APT keyrings")?;

    let apt = || {
        let mut apt = command("apt-get");
        if let Some(inputs) = std::env::var_os("RUGIX_INPUTS") {
            apt.env("APT_CONFIG", Path::new(&inputs).join("apt.conf"));
        }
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
    let update = execute(apt().arg("update"))?;
    if !update.status.success() {
        warn!("some APT sources are unavailable");
    }
    let targets = execute(apt().args([
        "indextargets",
        "--format",
        "$(REPO_URI) $(FILENAME)",
        "Created-By: Sources",
    ]))?;
    if !targets.status.success() {
        bail!("unable to read APT source indexes");
    }
    String::from_utf8(targets.stdout)
        .whatever("invalid APT index targets")?
        .lines()
        .filter_map(|target| {
            let (repository, path) = target.split_once(' ')?;
            let repository = repository.parse::<Url>().ok()?;
            if !matches!(repository.scheme(), "http" | "https") {
                warn!(
                    "ignoring APT source with unsupported URL {}",
                    public_url(&repository)
                );
                return None;
            }
            Some(
                fs::read_to_string(path)
                    .whatever("unable to read APT source index")
                    .map(|index| (repository, index)),
            )
        })
        .collect()
}

/// Execute an APT command and log its errors without the credentials of repositories.
fn execute(command: &mut Command) -> BakeryResult<Output> {
    let output = command.output().whatever("unable to execute apt-get")?;
    for line in redact_urls(&String::from_utf8_lossy(&output.stderr)).lines() {
        warn!("{line}");
    }
    Ok(output)
}

/// Copy the APT configuration of a root filesystem and enable its source packages.
fn stage_config(rootfs: &Path, config: &Path) -> BakeryResult<()> {
    resolve(rootfs, "etc/apt")
        .whatever("the root filesystem has no APT configuration")
        .and_then(|original| crate::utils::fs::copy_recursive(original, config))?;
    // Options and hooks of the target system must not affect the build.
    for path in ["apt.conf", "apt.conf.d", "sources.list", "sources.list.d"] {
        super::super::run(command("rm").arg("-rf").arg(config.join(path)))?;
    }
    for directory in ["apt.conf.d", "sources.list.d"] {
        fs::create_dir(config.join(directory)).whatever("unable to create APT directory")?;
    }

    let mut files = vec!["sources.list".to_owned()];
    if let Ok(directory) = resolve(rootfs, "etc/apt/sources.list.d") {
        for entry in fs::read_dir(directory).whatever("unable to read APT sources")? {
            let name = entry.whatever("unable to read APT source")?.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".list") || name.ends_with(".sources") {
                files.push(format!("sources.list.d/{name}"));
            }
        }
    }
    for file in files {
        // APT also ignores directories and broken links.
        let Some(source) = resolve(rootfs, &format!("etc/apt/{file}"))
            .ok()
            .filter(|path| path.is_file())
        else {
            continue;
        };
        let content = fs::read(source).whatever("unable to read APT source")?;
        fs::write(
            config.join(file),
            source_entries(&String::from_utf8_lossy(&content)),
        )
        .whatever("unable to write APT source")?;
    }
    Ok(())
}

/// Resolve a path like a process in the root filesystem would.
///
/// Without this, absolute links would refer to files of the build container.
pub(crate) fn resolve(rootfs: &Path, path: &str) -> io::Result<PathBuf> {
    let rootfs = File::open(rootfs)?;
    let descriptor = fcntl::openat2(
        rootfs.as_raw_fd(),
        path,
        OpenHow::new()
            .flags(OFlag::O_PATH | OFlag::O_CLOEXEC)
            .resolve(ResolveFlag::RESOLVE_IN_ROOT),
    )?;
    // SAFETY: The file descriptor has just been opened and has no other owner.
    let descriptor = unsafe { OwnedFd::from_raw_fd(descriptor) };
    fs::read_link(format!("/proc/self/fd/{}", descriptor.as_raw_fd()))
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

/// Names and digests of the files in a source package.
///
/// Repositories may sign the same source package with different keys, which only affects
/// its description.
fn contents(files: &[RemoteFile]) -> BTreeMap<&str, &str> {
    files
        .iter()
        .filter(|file| !file.name.ends_with(".dsc"))
        .map(|file| (file.name.as_str(), file.sha256.as_str()))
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
        assert_eq!(
            sources("Version: 1\nBuilt-Using: linux (>= 2)").unwrap(),
            ["linux unspecified", "package 1"]
        );
    }

    /// Source packages match by names and digests and need all files of their
    /// description.
    #[test]
    fn compare_source_packages() {
        let directory: Url = "https://example.com/pool".parse().unwrap();
        let file = |name, content| {
            RemoteFile::new(&directory, name, &sha256(content)).expect("file is valid")
        };
        let files = [
            file("a_1.dsc", b"signed"),
            file("a_1.tar.xz", b"tar"),
            file("a_1.diff.xz", b"diff"),
        ];
        let resigned = [&files[2..], &files[1..2], &[file("a_1.dsc", b"other")]].concat();
        let modified = [&files[..2], &[file("a_1.diff.xz", b"other")]].concat();
        let renamed = [&files[..2], &[file("b_1.diff.xz", b"diff")]].concat();
        assert_eq!(contents(&files), contents(&resigned));
        assert_ne!(contents(&files), contents(&modified));
        assert_ne!(contents(&files), contents(&renamed));

        let id = source_id("a", "1");
        let dsc = format!(
            "Source: a\nVersion: 1\nChecksums-Sha256:\n {} 3 a_1.tar.xz\n {} 4 a_1.diff.xz\n",
            files[1].sha256, files[2].sha256
        );
        check_complete(&id, &files, dsc.as_bytes()).unwrap();
        for incomplete in [&files[..2], &modified, &renamed] {
            check_complete(&id, incomplete, dsc.as_bytes()).unwrap_err();
        }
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
