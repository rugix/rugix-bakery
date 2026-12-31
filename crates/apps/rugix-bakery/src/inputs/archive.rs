//! Publish the records beside system artifacts and check a cold rebuild in the
//! original Bakery image. Replay hides the caller's project and cache.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use reportify::{bail, whatever, ResultExt};
use rugix_fs::mount::Mounted;
use sidex::types::Str;
use xscript::{run, Run};

use crate::cli::args::{Args, BakeCommand, ReplayInputs};
use crate::config::inputs::{BuildManifest, Lockfile};
use crate::project::ProjectRef;
use crate::{build, BakeryResult};

use super::{hash, read, write, Session, Store, LOCK};

const MANIFEST: &str = "manifest.json";
const ARCHIVE: &str = "inputs.tar";

#[derive(Clone, Debug)]
pub struct Invocation {
    arguments: Vec<Str>,
    config: Option<Str>,
}

impl Invocation {
    /// Preserve the user's selections, independently of the output location.
    pub fn new(args: &Args, cmd: &BakeCommand) -> BakeryResult<Self> {
        let BakeCommand::System {
            artifact,
            disable_compression,
            release,
            params,
            mixins,
            ..
        } = cmd
        else {
            unreachable!()
        };
        let mut arguments = vec![];
        let mut add =
            |name: &str, value: &str| arguments.push(Str::from(format!("--{name}={value}")));
        let release = release.release_info();
        for (name, value) in [
            ("release-id", release.system_id),
            ("release-version", release.release_version),
            ("system-version", release.system_version),
        ] {
            if let Some(value) = value {
                add(name, &value);
            }
        }
        for item in artifact {
            add("artifact", item);
        }
        for item in &params.param_files {
            add("param-file", utf8(item)?);
        }
        for item in &mixins.enable_mixins {
            add("enable-mixin", item);
        }
        for item in &mixins.disable_mixins {
            add("disable-mixin", item);
        }
        if *disable_compression {
            arguments.push("--disable-compression".into());
        }
        if mixins.no_default_mixins {
            arguments.push("--no-default-mixins".into());
        }
        Ok(Self {
            arguments,
            config: args
                .config
                .as_deref()
                .map(utf8)
                .transpose()?
                .map(Into::into),
        })
    }

    pub fn publish(
        &self,
        project: &ProjectRef,
        system: &str,
        architecture: &str,
        epoch: u64,
        dir: &Path,
        artifacts: &mut BTreeMap<Str, PathBuf>,
    ) -> BakeryResult<()> {
        if artifacts.contains_key(MANIFEST) || artifacts.contains_key(ARCHIVE) {
            bail!("manifest.json and inputs.tar are reserved system output names");
        }
        let mut manifest = BuildManifest {
            version: 1,
            system: system.into(),
            architecture: architecture.into(),
            bakery: rugix_version::RUGIX_GIT_VERSION.into(),
            image: std::env::var("RUGIX_BAKERY_IMAGE").ok().map(Into::into),
            source_date_epoch: epoch,
            arguments: self.arguments.clone().into(),
            config: self.config.clone(),
            inputs: Default::default(),
            consumers: Default::default(),
            outputs: Default::default(),
            secrets: Default::default(),
            project: None,
        };
        for (name, path) in artifacts.iter() {
            let digest = if path.is_dir() {
                build::cache::publication_hash(path)?
            } else {
                hash(path)?
            };
            manifest.outputs.insert(name.clone(), digest.into());
        }
        let path = dir.join(MANIFEST);
        if let Some(session) = &project.inputs {
            let state = session.state.lock().expect("input ledger poisoned");
            manifest.inputs = state
                .used
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            manifest.consumers = state
                .consumers
                .iter()
                .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
                .collect();
            manifest.secrets = state
                .secrets
                .iter()
                .map(|p| utf8(p).map(Str::from))
                .collect::<BakeryResult<Vec<_>>>()?
                .into();
        }
        if let Some(session) = project.inputs.as_ref().filter(|s| s.archive) {
            let snapshot = dir.join("project.tar");
            let secrets = session
                .state
                .lock()
                .expect("input ledger poisoned")
                .secrets
                .clone();
            snapshot_project(project.dir(), &snapshot, &secrets, self)?;
            manifest.project = Some(hash(&snapshot)?.into());
            write(&path, &manifest)?;
            let archive = session.pack(dir, &manifest)?;
            artifacts.insert(ARCHIVE.into(), archive);
        } else {
            write(&path, &manifest)?;
        }
        artifacts.insert(MANIFEST.into(), path);
        Ok(())
    }
}

impl Session {
    /// Keep declared signing material outside the release archive.
    pub fn record_secret(&self, project: &Path, path: &Path) -> BakeryResult<()> {
        let path = fs::canonicalize(path).whatever("unable to locate secret binding")?;
        if let Ok(relative) = path.strip_prefix(project) {
            if self.archive && relative.starts_with(".rugix") {
                bail!("cannot archive a secret generated inside .rugix. Bind a project file or directory");
            }
            self.state
                .lock()
                .expect("input ledger poisoned")
                .secrets
                .insert(relative.to_owned());
        } else if self.archive {
            bail!("input archives require project-relative secret paths");
        }
        Ok(())
    }

    fn pack(&self, dir: &Path, manifest: &BuildManifest) -> BakeryResult<PathBuf> {
        if !Path::new("/run/rugix/image.tar").is_file() {
            bail!("use an updated run-bakery launcher to archive the Bakery image");
        }
        let local =
            std::env::var("RUGIX_BAKERY_LOCAL_ID").whatever("missing local Bakery image ID")?;
        fs::write(dir.join("image.id"), local).whatever("unable to record local Bakery image")?;
        write(&dir.join(LOCK), &Lockfile::new(1, manifest.inputs.clone()))?;
        let archive = dir.join(ARCHIVE);
        let mut names = BTreeSet::new();
        for entry in manifest.inputs.values() {
            if let Some(digest) = &entry.sha256 {
                if names.insert(format!("blobs/{digest}"))
                    && hash(&self.store.blob(digest)?)? != digest.as_str()
                {
                    bail!("corrupt input {digest}");
                }
            }
        }
        let list = dir.join("files");
        fs::write(
            &list,
            names
                .into_iter()
                .map(|name| name + "\n")
                .collect::<String>(),
        )
        .whatever("unable to list archive inputs")?;
        let file = fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&archive)
            .whatever("unable to create private input archive")?;
        let status = Command::new("tar")
            .args(["-cf", "-"])
            .stdout(file)
            .arg("-C")
            .arg(dir)
            .args(["image.id", MANIFEST, LOCK, "project.tar", "-C"])
            .arg(&self.store.0)
            .arg("-T")
            .arg(list)
            .args(["-C", "/run/rugix", "image.tar"])
            .status()
            .whatever("unable to archive inputs")?;
        if !status.success() {
            bail!("unable to create input archive");
        }
        Ok(archive)
    }
}

pub(crate) fn tracked_files(project: &Path) -> BakeryResult<Vec<u8>> {
    let output = Command::new("git")
        .current_dir(project)
        .args([
            "-c",
            "safe.directory=/project",
            "ls-files",
            "-z",
            "--cached",
        ])
        .output()
        .whatever("unable to list tracked project files")?;
    if !output.status.success() {
        bail!("unable to enumerate Git inputs. Add build inputs to the Git index first");
    }
    Ok(output.stdout)
}

/// Archive only tracked working-tree files. In particular never traverse the
/// project directory, which can contain credentials, caches and prior releases.
fn snapshot_project(
    project: &Path,
    destination: &Path,
    secrets: &BTreeSet<PathBuf>,
    invocation: &Invocation,
) -> BakeryResult<()> {
    let files = tracked_files(project)?;
    let config = project.join(invocation.config.as_deref().unwrap_or("rugix-bakery.toml"));
    let local = config.with_extension("local.toml");
    let mut required = BTreeSet::from([config]);
    if super::exists(&local)? {
        required.insert(local);
    }
    for argument in &invocation.arguments {
        if let Some(path) = argument.strip_prefix("--param-file=") {
            required.insert(project.join(path));
        }
    }
    let mut names = BTreeSet::new();
    for name in files.split(|byte| *byte == 0).filter(|n| !n.is_empty()) {
        let relative = Path::new(OsStr::from_bytes(name));
        if relative.starts_with(".rugix") || relative.starts_with("build") {
            bail!("cannot snapshot tracked files under .rugix/ or build/: {relative:?}");
        }
        if relative == Path::new(LOCK) {
            continue;
        }
        let path = project.join(relative);
        let metadata = path
            .symlink_metadata()
            .whatever_with(|_| format!("missing tracked input {relative:?}"))?;
        if metadata.is_dir() {
            bail!("cannot archive Git submodule {relative:?}");
        }
        if secrets.iter().any(|secret| relative.starts_with(secret)) {
            bail!("declared secret is tracked by Git. Remove it from the index before archiving");
        }
        required.remove(&path);
        // Preserve directory metadata as part of the tooling image context.
        names.extend(relative.ancestors().filter(|p| !p.as_os_str().is_empty()));
    }
    if !required.is_empty() {
        bail!(
            "add configuration and parameter files to the Git index before archiving: {required:?}"
        );
    }
    let mut paths = Vec::new();
    for path in names {
        paths.extend_from_slice(path.as_os_str().as_bytes());
        paths.push(0);
    }
    snapshot_files(project, destination, &paths)
}

pub(crate) fn snapshot_files(project: &Path, destination: &Path, paths: &[u8]) -> BakeryResult<()> {
    let list = destination.with_extension("files");
    fs::write(&list, paths).whatever("unable to list project files")?;
    run!([
        "tar",
        "-cf",
        destination,
        "-C",
        project,
        "--numeric-owner",
        "--acls",
        "--selinux",
        "--xattrs",
        "--xattrs-include=*",
        "--no-recursion",
        "--null",
        "-T",
        list
    ])
    .whatever("unable to archive project")?;
    Ok(())
}

/// Verification checks byte identity. A rebuild also recovers divergent outputs.
pub enum Replay<'a> {
    Verify,
    Rebuild(Option<&'a Path>),
}

/// Restore a trusted release without reading configuration from the current project.
pub fn replay(inputs: &ReplayInputs, mode: Replay<'_>) -> BakeryResult<()> {
    let workspace = tempfile::tempdir().whatever("unable to stage archived project")?;
    // Keep staging private while allowing non-root build steps to traverse /project.
    let project = workspace.path().join("project");
    let project = project.as_path();
    let dir = project.join(".rugix/inputs");
    fs::create_dir_all(&dir).whatever("unable to stage archived inputs")?;
    run!([
        "tar",
        "-xf",
        &inputs.archive,
        "-C",
        &dir,
        "--exclude=image.tar"
    ])
    .whatever("unable to extract input archive")?;
    let manifest: BuildManifest = read(&dir.join(MANIFEST))?;
    if manifest.version != 1 {
        bail!("unsupported manifest version {}", manifest.version);
    }
    let image = std::env::var("RUGIX_BAKERY_LOCAL_ID").whatever("missing local Bakery image ID")?;
    let expected =
        fs::read_to_string(dir.join("image.id")).whatever("missing archived image ID")?;
    if image.trim_start_matches("sha256:") != expected.trim_start_matches("sha256:") {
        bail!("this archive requires Bakery image {expected}. Load image.tar and set RUGIX_BAKERY_IMAGE to {expected}");
    }
    let destination = match mode {
        Replay::Verify => None,
        Replay::Rebuild(output) => {
            if output.is_none()
                && Path::new(manifest.system.as_str())
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_)))
            {
                bail!("invalid system name for rebuild output");
            }
            let output = output.map_or_else(
                || Path::new("build").join(manifest.system.as_str()),
                PathBuf::from,
            );
            check_destination(&output)?;
            Some(output)
        }
    };
    let snapshot = dir.join("project.tar");
    if manifest.project.as_deref() != Some(&hash(&snapshot)?) {
        bail!("project snapshot digest mismatch");
    }
    let store = Store(dir.clone());
    for (key, entry) in &manifest.inputs {
        if let Some(digest) = &entry.sha256 {
            if hash(&store.blob(digest)?)? != digest.as_str() {
                bail!("input digest mismatch for {key}");
            }
        }
    }
    crate::oven::archive::extract(&snapshot, project).whatever("unable to restore project")?;
    let lock: Lockfile = read(&dir.join(LOCK))?;
    if lock.entries != manifest.inputs {
        bail!("archived lockfile differs from manifest");
    }
    fs::copy(dir.join(LOCK), project.join(LOCK)).whatever("unable to restore lockfile")?;
    for name in &manifest.secrets {
        let relative = Path::new(name.as_str());
        if relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        {
            bail!("invalid secret path");
        }
        let secrets = inputs
            .secrets
            .as_ref()
            .ok_or_else(|| whatever!("supply {name} via --secrets"))?;
        let destination = project.join(relative);
        fs::create_dir_all(destination.parent().expect("secret is inside the project"))
            .whatever("unable to prepare secret directory")?;
        run!(["cp", "-aT", "--", secrets.join(relative), destination])
            .whatever_with(|_| format!("unable to restore secret {name}"))?;
    }

    bake_offline(project, &manifest)?;
    let directory = project.join("build/reproduced");
    let actual: BuildManifest = read(&directory.join(MANIFEST))?;
    if actual.inputs != manifest.inputs {
        bail!("rebuild consumed different inputs");
    }
    if actual.outputs != manifest.outputs {
        let changed: BTreeSet<_> = manifest
            .outputs
            .keys()
            .chain(actual.outputs.keys())
            .filter(|k| actual.outputs.get(*k) != manifest.outputs.get(*k))
            .collect();
        if destination.is_none() {
            bail!("reproduced artifacts differ: {changed:?}");
        }
        tracing::warn!("rebuilt artifacts differ from the original release: {changed:?}");
    } else {
        tracing::info!(
            "Verified {} artifacts for {}",
            actual.outputs.len(),
            actual.system
        );
    }
    if let Some(output) = destination {
        let mut artifacts = BTreeMap::new();
        for name in actual
            .outputs
            .keys()
            .map(|name| name.as_str())
            .chain([MANIFEST])
        {
            artifacts.insert(name.into(), directory.join(name));
        }
        check_destination(&output)?;
        build::publish_new(&artifacts, &output, Path::new("."))?;
        tracing::info!("Rebuilt {} in {}", actual.system, output.display());
    }
    Ok(())
}

/// Only paths inside the mounted project survive the container.
fn check_destination(output: &Path) -> BakeryResult<()> {
    if output
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        bail!("rebuild output must be inside the project directory");
    }
    let project = std::env::current_dir().whatever("unable to locate project")?;
    let target = project.join(output);
    let ancestor = target
        .ancestors()
        .find(|p| p.exists())
        .unwrap_or(Path::new("/"));
    if !fs::canonicalize(ancestor)
        .whatever("unable to resolve rebuild output")?
        .starts_with(&project)
    {
        bail!("rebuild output must be inside the project directory");
    }
    if super::exists(output)? || output.is_symlink() {
        bail!("rebuild output {output:?} already exists. Choose a new directory with --output");
    }
    Ok(())
}

/// Cover both project mounts and the shared cache before running any archived code.
fn bake_offline(project: &Path, manifest: &BuildManifest) -> BakeryResult<()> {
    let image = manifest
        .image
        .as_deref()
        .ok_or_else(|| whatever!("missing Bakery image reference"))?;
    let date = jiff::Timestamp::from_second(
        i64::try_from(manifest.source_date_epoch).whatever("invalid epoch")?,
    )
    .whatever("invalid source date")?;
    let cache = project.with_file_name("cache");
    fs::create_dir(&cache).whatever("unable to stage empty cache")?;
    let _cache =
        Mounted::bind(&cache, "/run/rugix/bakery/cache").whatever("unable to isolate cache")?;
    let _context = Mounted::bind(project, "/run/rugix/bakery/context")
        .whatever("unable to isolate build context")?;
    let _project = Mounted::bind(project, "/project").whatever("unable to isolate project")?;
    let mut command = Command::new("unshare");
    command
        .args([
            "--net",
            "--",
            "sh",
            "-ec",
            r#"ip link set lo up; exec "$@""#,
            "replay",
        ])
        .stdin(Stdio::null())
        .arg(std::env::current_exe().whatever("unable to locate Bakery")?)
        .current_dir("/project")
        .env_remove("RUGIX_HOST_PROJECT_DIR")
        .env("RUGIX_BAKERY_IMAGE", image);
    if let Some(config) = &manifest.config {
        command.arg(format!("--config={config}"));
    }
    command
        .args([
            "bake",
            "system",
            &manifest.system,
            "--frozen",
            "--output=build/reproduced",
        ])
        .arg(format!("--source-date={date}"))
        .args(manifest.arguments.iter().map(|arg| arg.as_str()));
    if !crate::utils::command::execute(&mut command)?
        .status
        .success()
    {
        bail!("offline system build failed");
    }
    Ok(())
}

fn utf8(path: &Path) -> BakeryResult<&str> {
    path.to_str()
        .ok_or_else(|| whatever!("build input paths must be UTF-8"))
}
