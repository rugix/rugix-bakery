//! Generate static scripts and cache project names for offline completion.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use clap::CommandFactory;
use clap_complete::{Generator, Shell};
use reportify::{whatever, ResultExt};
use tempfile::Builder;

use super::args::Args;
use crate::config::catalog::DefinitionKind;
use crate::project::catalog::Catalog;
use crate::project::envs::Envs;
use crate::project::repositories::ProjectRepositories;
use crate::BakeryResult;

/// Generate from the public CLI only. Never embed project data in executable code.
pub fn print(shell: Shell) -> BakeryResult<()> {
    let name = if std::env::var_os("RUGIX_BAKERY_LAUNCHER").is_some() {
        "run-bakery"
    } else {
        "rugix-bakery"
    };
    let args = Args::command();
    let mut command = clap::Command::new(name)
        .bin_name(name)
        .version(rugix_version::RUGIX_GIT_VERSION)
        .args(args.get_arguments().cloned())
        .subcommands(
            args.get_subcommands()
                .filter(|cmd| !cmd.is_hide_set())
                .cloned(),
        );
    command.build();
    let mut script = Vec::new();
    shell
        .try_generate(&command, &mut script)
        .whatever("failed to generate shell completions")?;
    let mut script = String::from_utf8(script).whatever("invalid shell completion script")?;
    match shell {
        Shell::Bash | Shell::Zsh => {
            // clap_complete has no extension point for offline positional candidates.
            let start = format!("_{name}() {{\n");
            let offset = script
                .find(&start)
                .ok_or_else(|| whatever!("missing shell completion function"))?;
            script.insert_str(offset + start.len(), include_str!("candidates.sh"));
        }
        Shell::Fish => {
            script.push_str(include_str!("candidates.fish"));
            script.push_str(&format!(
                "complete -c {name} -f -n '__rugix_bakery_candidates >/dev/null' -a '(__rugix_bakery_candidates)'\n"
            ));
        }
        _ => {}
    }
    std::io::stdout()
        .write_all(script.as_bytes())
        .whatever("failed to write shell completions")
}

/// Refresh the full index on pull, without fetching anything just for completion.
pub fn refresh(dir: &Path, repositories: Arc<ProjectRepositories>) {
    let catalog = Catalog::new(repositories.clone());
    for kind in [
        DefinitionKind::Layer,
        DefinitionKind::Recipe,
        DefinitionKind::Rule,
    ] {
        match catalog.available(kind, None) {
            Ok(names) => cache(dir, kind.directory(), names),
            Err(error) => tracing::debug!(?error, "unable to list completion candidates"),
        }
    }
    match Envs::load(repositories) {
        Ok(envs) => cache(dir, "envs", envs.available().into_keys()),
        Err(error) => tracing::debug!(?error, "unable to list envs for completion"),
    }
}

/// A missing or unwritable index must never prevent a build.
pub fn cache(dir: &Path, kind: &str, names: impl IntoIterator<Item = impl AsRef<str>>) {
    let directory = dir.join(".rugix/completions");
    if dir.join(".rugix").is_symlink() || directory.is_symlink() {
        tracing::debug!(kind, "skipping symlinked shell completion directory");
        return;
    }
    if let Err(error) = write_index(&directory, kind, names) {
        tracing::debug!(?error, kind, "unable to update shell completions");
    }
}

/// Publish atomically and allow the host user to read a container-created index.
fn write_index(
    dir: &Path,
    kind: &str,
    names: impl IntoIterator<Item = impl AsRef<str>>,
) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut file = Builder::new()
        .permissions(fs::Permissions::from_mode(0o644))
        .tempfile_in(dir)?;
    for name in names {
        let name = name.as_ref();
        if !name.contains('\n') {
            writeln!(file, "{name}")?;
        }
    }
    file.persist(dir.join(kind))?;
    Ok(())
}
