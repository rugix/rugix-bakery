//! Helpers for materializing Git sources.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use sha1::{Digest, Sha1};
use xscript::{read_str, run, LocalEnv, Run};

use crate::config::inputs::InputKind;
use crate::inputs::{helper, Session};
use reportify::{bail, ResultExt};

use crate::config::repositories::GitSourceConfig;
use crate::BakeryResult;

/// A globally unique id of a Git source.
///
/// The id is computed by hashing the URL of the source.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SourceId(Arc<str>);

impl SourceId {
    /// Create a source id from a hex-encoded hash.
    pub(crate) fn from_hash(hash: &str) -> Self {
        Self(hash.into())
    }

    /// The string representation of the id.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The short string representation of the id.
    pub fn as_short_str(&self) -> &str {
        &self.as_str()[..6]
    }
}

impl std::fmt::Display for SourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Compute the globally unique id of a Git source.
pub fn compute_git_source_id(config: &GitSourceConfig) -> SourceId {
    let mut hasher = Sha1::new();
    hasher.update(b"git");
    hasher.update(config.url.as_bytes());
    if let Some(inner_path) = &config.dir {
        hasher.update(inner_path.as_bytes());
    }
    SourceId(hex::encode(&hasher.finalize()[..]).into())
}

/// Build from a snapshot of the selected commit. Reusing the snapshot also
/// keeps untracked files in a developer checkout out of the build.
pub fn materialize_snapshot(
    session: &Session,
    config: &GitSourceConfig,
    id: &SourceId,
) -> BakeryResult<PathBuf> {
    if config.url.contains("://") {
        helper::validate_lockable_url(&config.url)?;
    }
    let request = serde_json::to_string(config).whatever("unable to encode Git request")?;
    let key = format!("git/{}", id.as_short_str());
    let entry =
        session
            .store
            .resolve(&key, InputKind::Repository, &request, |previous, file| {
                let temp = tempfile::tempdir().whatever("unable to stage Git source")?;
                let path = temp.path().join("repo");
                let commit = if let Some(previous) = previous {
                    let commit = previous.value.as_deref().unwrap_or_default();
                    if !matches!(commit.len(), 40 | 64)
                        || !commit.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        bail!("invalid locked commit");
                    }
                    run!(["git", "clone", "--no-checkout", "--", &config.url, &path])
                        .whatever("unable to clone locked repository")?;
                    commit.to_string()
                } else {
                    check_out_git_source(config, &path, false)?;
                    rev_parse(&LocalEnv::new(&path), "HEAD^{commit}")?
                };
                // Keep the same files as a checkout, even with export attributes.
                fs::write(
                    path.join(".git/info/attributes"),
                    "* -export-ignore -export-subst\n",
                )
                .whatever("unable to configure repository snapshot")?;
                let success = Command::new("git")
                    .current_dir(path)
                    .args(["archive", "--format=tar", "--output"])
                    .arg(file)
                    .arg(&commit)
                    .status()
                    .whatever("unable to archive Git repository")?;
                if !success.success() {
                    bail!("unable to archive Git commit {commit}");
                }
                Ok(Some(commit))
            })?;
    let root = session.store.0.join("repositories").join(id.as_str());
    if root.exists() {
        fs::remove_dir_all(&root).whatever("unable to reset repository")?;
    }
    fs::create_dir_all(&root).whatever("unable to create repository directory")?;
    let file = session.store.file(&entry)?;
    run!(["tar", "-xf", file, "-C", &root]).whatever("unable to restore repository")?;
    session.commit(&key)?;
    Ok(root.join(config.dir.as_deref().unwrap_or("")))
}

/// Check out the Git repository in the given directory.
///
/// The *fetch* flag indicates whether updates should be fetched from the remote.
pub fn check_out_git_source(
    config: &GitSourceConfig,
    path: &Path,
    fetch: bool,
) -> BakeryResult<()> {
    if !path.exists() {
        run!(["git", "clone", &config.url, path]).whatever("unable to clone repository")?;
    }
    let env = LocalEnv::new(path);
    if fetch {
        run!(env, ["git", "fetch", "--all"]).whatever("unable to fetch updates of repository")?;
    }

    let commit = 'parsing: {
        if let Some(tag) = &config.tag {
            break 'parsing rev_parse(&env, &format!("refs/tags/{tag}^{{commit}}"))?;
        }
        if let Some(branch) = &config.branch {
            break 'parsing rev_parse(&env, &format!("refs/remotes/origin/{branch}^{{commit}}"))?;
        }
        if let Some(rev) = &config.rev {
            break 'parsing resolve_rev(&env, rev)?;
        }

        rev_parse(&env, "refs/remotes/origin/HEAD^{commit}")?
    };

    let head = rev_parse(&env, "HEAD^{commit}")?;
    if head != commit {
        run!(env, ["git", "checkout", commit]).whatever("error checking out commit")?;
    }
    Ok(())
}

/// wrapper around a call to git's `rev-parse`.
// A macro was previously used to pass rev as a format string literal which was then
// interpolated by read_str!. The problem with this approach was that the `.whatever()`
// call made the Result not easily processable with common Result operators.
fn rev_parse(env: &LocalEnv, rev: &str) -> BakeryResult<String> {
    read_str!(env, ["git", "rev-parse", "--verify", rev])
        .whatever_with(|_| format!("unable to parse rev {rev}"))
}

/// Resolves a revision to a commit by checking tags and branches first,
/// and only then treats `rev` as a commit hash and resolves it.
fn resolve_rev(env: &LocalEnv, rev: &str) -> BakeryResult<String> {
    for reference in [
        format!("refs/tags/{rev}^{{commit}}"),
        format!("refs/remotes/origin/{rev}^{{commit}}"),
        format!("{rev}^{{commit}}"),
    ] {
        if let Ok(commit) = read_str!(env, ["git", "rev-parse", "--verify", &reference]) {
            return Ok(commit);
        }
    }
    bail!("unable to parse rev {rev}")
}
