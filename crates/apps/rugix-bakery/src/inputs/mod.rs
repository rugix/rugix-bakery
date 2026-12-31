//! Resolve build inputs once, track their consumers and retain the bytes for offline use.
//!
//! The executor serializes nodes. Helpers in one node can run concurrently, so each
//! key has its own file. Only Bakery publishes changes to the project lockfile.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use reportify::{bail, whatever, ResultExt};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sidex::types::{Seq, Str};

use crate::config::inputs::{InputKind, Lockfile, Resolution};
use crate::BakeryResult;

pub mod apt;
pub mod archive;
pub mod helper;

pub const LOCK: &str = "rugix-bakery.lock";
pub const MOUNT: &str = "/run/rugix/bakery/inputs";
pub type Entries = BTreeMap<Str, Resolution>;

#[derive(Debug)]
pub struct Session {
    pub store: Store,
    lock_path: PathBuf,
    _guard: File,
    state: Mutex<State>,
    pub archive: bool,
    frozen: bool,
}

#[derive(Debug, Default)]
struct State {
    locks: Entries,
    targets: BTreeMap<Str, Seq<Str>>,
    used: Entries,
    secrets: BTreeSet<PathBuf>,
    consumers: BTreeMap<Str, BTreeSet<Str>>,
}

/// Files shared with helpers, including helpers inside chroots.
#[derive(Debug, Clone)]
pub struct Store(pub PathBuf);

impl Session {
    pub fn open(project: &Path, frozen: bool, archive: bool) -> BakeryResult<Self> {
        let guard = exclusive(project)?;
        let lock_path = project.join(LOCK);
        let state = State::load(&lock_path, frozen)?;
        let store = Store(project.join(".rugix/inputs"));
        for name in ["used", "entries"] {
            let path = store.0.join(name);
            if exists(&path)? {
                fs::remove_dir_all(&path).whatever("unable to reset input records")?;
            }
            fs::create_dir_all(path).whatever("unable to create input records")?;
        }
        let blobs = store.0.join("blobs");
        fs::create_dir_all(&blobs).whatever("unable to create input store")?;
        // Helpers in chroots see the store but may not see the project directory.
        crate::utils::fs::assign_project_owner(project, &blobs)?;
        write(&store.0.join("frozen"), &frozen)?;
        apt::prepare(&store)?;
        for (key, entry) in &state.locks {
            // A normal build resolves mutable inputs once per invocation.
            if frozen || entry.kind == InputKind::Generated {
                write(&store.path("entries", key), entry)?;
            }
        }
        Ok(Self {
            _guard: guard,
            store,
            lock_path,
            archive,
            frozen,
            state: Mutex::new(state),
        })
    }

    /// Pin the immutable image picked by the host launcher before loading any code.
    pub fn pin_runtime(&self) -> BakeryResult<()> {
        let image = std::env::var("RUGIX_BAKERY_IMAGE")
            .whatever("locking requires the run-bakery launcher")?;
        let entry = self.store.resolve(
            "bakery",
            InputKind::Bakery,
            std::env::consts::ARCH,
            |_, _| Ok(Some(image.clone())),
        )?;
        if entry.value.as_deref() != Some(&image) {
            bail!("Bakery image differs from the lock. Set RUGIX_BAKERY_IMAGE to the recorded reference or bake without --frozen");
        }
        self.commit("launcher")?;
        Ok(())
    }

    /// Take the records left by this successful operation.
    pub fn commit(&self, label: &str) -> BakeryResult<Entries> {
        let mut entries = Entries::new();
        for record in
            fs::read_dir(self.store.0.join("used")).whatever("unable to list resolved inputs")?
        {
            let path = record.whatever("unable to list input")?.path();
            let key: Str = read(&path)?;
            let entry = read(&self.store.path("entries", &key))?;
            entries.insert(key, entry);
            fs::remove_file(path).whatever("unable to clear input registration")?;
        }
        self.record(label, &entries)?;
        Ok(entries)
    }

    /// Check only the entries consumed by the previous execution.
    pub fn can_reuse(&self, entries: &Entries) -> BakeryResult<bool> {
        let state = self.state.lock().expect("input ledger poisoned");
        for (key, entry) in entries {
            if (!self.frozen && entry.kind != InputKind::Generated)
                || state.locks.get(key) != Some(entry)
            {
                return Ok(false);
            }
            if self.archive {
                if let Some(digest) = &entry.sha256 {
                    let path = self.store.blob(digest)?;
                    if !exists(&path)? || hash(&path)? != digest.as_str() {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    pub fn record(&self, label: &str, entries: &Entries) -> BakeryResult<()> {
        let mut state = self.state.lock().expect("input ledger poisoned");
        let mut changed = false;
        for (key, entry) in entries {
            let previous = state.locks.get(key);
            if (self.frozen && previous != Some(entry))
                || state.used.get(key).is_some_and(|used| used != entry)
            {
                bail!("conflicting resolutions for {key}");
            }
            // Persist identities across failed builds, but stage mutable inputs until success.
            if entry.kind == InputKind::Generated && previous != Some(entry) {
                state.locks.insert(key.clone(), entry.clone());
                changed = true;
            }
            state.used.insert(key.clone(), entry.clone());
            state
                .consumers
                .entry(key.clone())
                .or_default()
                .insert(label.into());
        }
        if changed {
            state.save(&self.lock_path)?;
        }
        Ok(())
    }

    /// Publish this invocation's resolutions and retire requests no target uses.
    pub fn finish(&self, target: Str) -> BakeryResult<()> {
        if self.frozen {
            return Ok(());
        }
        let mut state = self.state.lock().expect("input ledger poisoned");
        let State {
            locks,
            targets,
            used,
            ..
        } = &mut *state;
        targets.insert(target, used.keys().cloned().collect());
        let live: BTreeSet<_> = targets.values().flat_map(|keys| keys.iter()).collect();
        locks.retain(|key, entry| entry.kind == InputKind::Generated || live.contains(key));
        locks.append(used);
        state.save(&self.lock_path)
    }
}

/// Qualify local names by their defining repository, independently of the caller.
pub fn scope(project: &Path, directory: &Path, kind: &str) -> String {
    let relative = directory
        .strip_prefix(project.join(".rugix/inputs/repositories"))
        .or_else(|_| directory.strip_prefix(project))
        .or_else(|_| directory.strip_prefix(crate::paths::repositories_dir()))
        .unwrap_or(directory);
    let name = relative.file_name().unwrap_or_default().to_string_lossy();
    let prefix = relative
        .parent()
        .and_then(Path::parent)
        .unwrap_or(Path::new(""));
    format!("{kind}/{}", prefix.join(name.as_ref()).display())
}

enum Acquisition {
    Resolve,
    Record,
}

impl Store {
    /// Resolve once per key. A missing blob can only be replenished with identical bytes.
    pub fn resolve(
        &self,
        name: &str,
        kind: InputKind,
        request: &str,
        acquire: impl FnOnce(Option<&Resolution>, &Path) -> BakeryResult<Option<String>>,
    ) -> BakeryResult<Resolution> {
        self.acquire(name, kind, request, Acquisition::Resolve, acquire)
    }

    fn acquire(
        &self,
        name: &str,
        kind: InputKind,
        request: &str,
        mode: Acquisition,
        acquire: impl FnOnce(Option<&Resolution>, &Path) -> BakeryResult<Option<String>>,
    ) -> BakeryResult<Resolution> {
        let key = if request.is_empty() {
            name.to_owned()
        } else {
            format!(
                "{name}@{}",
                &hex::encode(Sha256::digest(request.as_bytes()))[..16]
            )
        };
        let path = self.path("entries", &key);
        let _guard = lock_file(&path.with_extension("lock"))?;
        let previous = if exists(&path)? {
            let entry: Resolution = read(&path)?;
            if entry.kind != kind || entry.request != request {
                bail!("input conflict for {key}");
            }
            Some(entry)
        } else {
            if self.frozen()? {
                bail!("missing locked input {key} ({request})");
            }
            None
        };
        let reusable = match &previous {
            _ if matches!(mode, Acquisition::Record) => None,
            Some(
                entry @ Resolution {
                    sha256: Some(digest),
                    ..
                },
            ) => {
                let blob = self.blob(digest)?;
                (exists(&blob)? && hash(&blob)? == digest.as_str()).then_some(entry)
            }
            _ => previous.as_ref(),
        };
        let entry = if let Some(entry) = reusable {
            entry.clone()
        } else {
            if previous.is_some() && kind == InputKind::Environment {
                bail!("missing or damaged tooling image for {key}. Restore .rugix/inputs/blobs from inputs.tar or bake without --frozen");
            }
            let dir = tempfile::tempdir_in(&self.0).whatever("unable to stage build input")?;
            let file = dir.path().join("input");
            let value = acquire(previous.as_ref(), &file)?;
            let mut entry = Resolution::new(kind, request);
            entry.value = value.map(Into::into);
            if exists(&file)? {
                entry.sha256 = Some(hash(&file)?.into());
                entry.size = Some(
                    fs::metadata(&file)
                        .whatever("unable to inspect input")?
                        .len(),
                );
            }
            if previous.as_ref().is_some_and(|old| old != &entry) {
                if self.frozen()? {
                    bail!("input {key} differs from its frozen lockfile entry");
                }
                bail!("input {key} changed during this build");
            }
            if let Some(digest) = &entry.sha256 {
                // Identical bytes share one blob, even across producers with different modes.
                fs::set_permissions(&file, fs::Permissions::from_mode(0o600))
                    .whatever("unable to protect input blob")?;
                crate::utils::fs::assign_project_owner(&self.0.join("blobs"), &file)?;
                fs::rename(&file, self.blob(digest)?).whatever("unable to retain input")?;
            }
            write(&path, &entry)?;
            entry
        };
        write(&self.path("used", &key), &key)?;
        Ok(entry)
    }

    /// Reuse only a file explicitly acquired by this operation.
    pub fn used_file(&self, name: &str) -> BakeryResult<PathBuf> {
        let mut found = None;
        for record in
            fs::read_dir(self.0.join("used")).whatever("unable to read input registrations")?
        {
            let key: Str = read(&record.whatever("unable to list registered input")?.path())?;
            if key.as_str() != name
                && !key
                    .strip_prefix(name)
                    .is_some_and(|tail| tail.starts_with('@') && tail.len() == 17)
            {
                continue;
            }
            let entry: Resolution = read(&self.path("entries", &key))?;
            if entry.kind != InputKind::File || found.is_some() {
                bail!("expected one retained file for {name}");
            }
            let file = self.file(&entry)?;
            if entry.sha256.as_deref() != Some(&hash(&file)?) {
                bail!("retained input {name} has changed");
            }
            found = Some(file);
        }
        found.ok_or_else(|| whatever!("no file registered for {name} in this operation"))
    }

    pub fn file(&self, entry: &Resolution) -> BakeryResult<PathBuf> {
        self.blob(
            entry
                .sha256
                .as_deref()
                .ok_or_else(|| whatever!("missing file digest"))?,
        )
    }

    fn blob(&self, digest: &str) -> BakeryResult<PathBuf> {
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("invalid input digest");
        }
        Ok(self.0.join("blobs").join(digest))
    }

    fn path(&self, dir: &str, key: &str) -> PathBuf {
        self.0
            .join(dir)
            .join(hex::encode(Sha256::digest(key.as_bytes())))
    }

    pub fn frozen(&self) -> BakeryResult<bool> {
        read(&self.0.join("frozen"))
    }
}

pub(crate) fn exclusive(project: &Path) -> BakeryResult<File> {
    fs::create_dir_all(project.join(".rugix")).whatever("unable to create project state")?;
    lock_file(&project.join(".rugix/inputs.lock"))
}

fn lock_file(path: &Path) -> BakeryResult<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .whatever("unable to open input lock")?;
    file.lock().whatever("unable to lock inputs")?;
    Ok(file)
}

pub fn exists(path: &Path) -> BakeryResult<bool> {
    path.try_exists()
        .whatever_with(|_| format!("unable to inspect input {path:?}"))
}

impl State {
    fn load(path: &Path, required: bool) -> BakeryResult<Self> {
        if !required && !exists(path)? {
            return Ok(Self::default());
        }
        let file: Lockfile = read(path)?;
        if file.version != 1 {
            bail!("unsupported lockfile version {}", file.version);
        }
        let locks: Entries = file
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let targets = match file.targets {
            Some(targets) => targets
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            None => {
                // A lockfile without target metadata may cover more than this invocation.
                let keys: Seq<_> = locks
                    .iter()
                    .filter(|(_, entry)| entry.kind != InputKind::Generated)
                    .map(|(key, _)| key.clone())
                    .collect();
                let mut targets = BTreeMap::new();
                if !keys.is_empty() {
                    targets.insert("unassigned".into(), keys);
                }
                targets
            }
        };
        Ok(Self {
            locks,
            targets,
            ..Self::default()
        })
    }

    fn save(&self, path: &Path) -> BakeryResult<()> {
        let mut file = Lockfile::new(
            1,
            self.locks
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        if !self.targets.is_empty() {
            file.targets = Some(
                self.targets
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            );
        }
        write(path, &file)?;
        crate::utils::fs::assign_project_owner(Path::new("."), path)
    }
}

fn restore(source: &Path, destination: &Path) -> BakeryResult<u64> {
    let size = fs::copy(source, destination).whatever("unable to restore locked input")?;
    fs::set_permissions(destination, fs::Permissions::from_mode(0o644))
        .whatever("unable to set restored file permissions")?;
    Ok(size)
}

pub fn hash(path: &Path) -> BakeryResult<String> {
    Ok(hex::encode(crate::utils::fs::file_digest(path)?))
}

fn read<T: DeserializeOwned>(path: &Path) -> BakeryResult<T> {
    let file = File::open(path).whatever_with(|_| format!("unable to open {path:?}"))?;
    serde_json::from_reader(io::BufReader::new(file))
        .whatever_with(|_| format!("invalid input record {path:?}"))
}

fn write(path: &Path, value: &impl Serialize) -> BakeryResult<()> {
    let parent = path.parent().expect("input record has a parent");
    let mut file =
        tempfile::NamedTempFile::new_in(parent).whatever("unable to stage input record")?;
    serde_json::to_writer_pretty(&mut file, value).whatever("unable to serialize input record")?;
    writeln!(file).whatever("unable to write input record")?;
    file.persist(path)
        .whatever("unable to publish input record")?;
    Ok(())
}
