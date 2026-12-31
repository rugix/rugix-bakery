//! Definition of the command line arguments.

use std::path::PathBuf;

use clap::Parser;
use rugix_bundle::manifest::versions::BundleVersions;

use crate::config::systems::Architecture;
use crate::oven::system::ReleaseInfo;
use crate::oven::{BundleOpts, MixinSelection};

/// Command line arguments.
#[derive(Debug, Parser)]
#[command(author, version = rugix_version::RUGIX_GIT_VERSION, about = None, long_about = None)]
pub struct Args {
    /// Path to the `rugix-bakery.toml` configuration file.
    #[clap(long)]
    pub config: Option<PathBuf>,
    /// Create rugix-bakery.lock and refresh the inputs used by this build.
    #[arg(long, global = true, conflicts_with = "frozen")]
    pub lock: bool,
    /// Use existing resolutions without refreshing or writing the lockfile.
    #[arg(long, global = true)]
    pub frozen: bool,
    /// The command to execute.
    #[clap(subcommand)]
    pub cmd: Command,
}

/// Commands of the CLI.
#[derive(Debug, Parser)]
pub enum Command {
    /// Verify a release against its trusted build manifest and compliance evidence
    /// offline.
    CheckRelease { directory: PathBuf },
    /// Rebuild a system offline from a trusted archive and keep the artifacts.
    ///
    /// Warn if outputs differ. Use reproduce to require an exact match.
    Rebuild {
        #[command(flatten)]
        inputs: ReplayInputs,
        /// New directory for the rebuilt artifacts (default: build/<system>).
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Verify the outputs of a trusted archive offline and discard the rebuild.
    Reproduce(ReplayInputs),
    /// Print a shell completion script to standard output.
    ///
    /// Bash, Fish and Zsh are supported. Other generators are best effort.
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Internal implementation entry points.
    #[clap(subcommand, hide = true)]
    Internal(InternalCommand),
    /// Build system artifacts, layers, or rules.
    #[clap(subcommand)]
    Bake(BakeCommand),
    /// Inspect, build, and enter tooling environments.
    #[clap(subcommand)]
    Envs(EnvsCommand),
    /// Discover and inspect repository-defined build rules.
    #[clap(subcommand)]
    Rules(DefinitionsCommand),
    /// Discover and inspect repository recipes.
    #[clap(subcommand)]
    Recipes(DefinitionsCommand),
    /// Discover and inspect layers and their architecture variants.
    #[clap(subcommand)]
    Layers(DefinitionsCommand),
    /// Run system tests.
    Test(TestCommand),
    /// Run a system in a VM.
    Run(RunCommand),
    /// List systems, recipes, and layers.
    #[clap(subcommand)]
    List(ListCommand),
    /// Pull in external repositories.
    Pull,
    /// Initialize the project from a template.
    Init(InitCommand),
    /// Spawn a shell in the Rugix Bakery Docker container.
    Shell,
    /// Control the cache of Rugix Bakery.
    #[clap(subcommand)]
    Cache(CacheCommand),
    /// Run Rugix Bundler.
    Bundler(BundlerCommand),
}

#[derive(Debug, clap::Args)]
pub struct ReleaseInfoArgs {
    #[clap(long)]
    pub release_id: Option<String>,
    #[clap(long)]
    pub release_version: Option<String>,
}

impl ReleaseInfoArgs {
    pub fn release_info(&self) -> ReleaseInfo {
        ReleaseInfo {
            system_id: self.release_id.clone(),
            release_version: self.release_version.clone(),
            system_version: None,
        }
    }
}

/// Release arguments for system and bundle builds.
#[derive(Debug, clap::Args)]
pub struct BundleReleaseArgs {
    #[clap(flatten)]
    release: ReleaseInfoArgs,
    /// Set the release version and supply it to bundle rules for rollback protection.
    #[clap(long, value_name = "VERSION", conflicts_with = "release_version", value_parser = parse_system_version)]
    system_version: Option<String>,
}

impl BundleReleaseArgs {
    pub fn release_info(&self) -> ReleaseInfo {
        ReleaseInfo {
            system_version: self.system_version.clone(),
            ..self.release.release_info()
        }
    }
}

fn parse_system_version(value: &str) -> Result<String, String> {
    BundleVersions::parse(Some(value), &[]).map_err(|_| {
        "expected a numeric version such as 42, 1.4.2, 2026.06.25, or 20260625071935, with optional prerelease and build metadata and without a leading v".to_owned()
    })?;
    Ok(value.to_owned())
}

/// The `list` command.
#[derive(Debug, Parser)]
pub enum ListCommand {
    /// List available images.
    Systems,
}

/// Inspect repository definitions without building them.
#[derive(Debug, Parser)]
pub enum DefinitionsCommand {
    /// List visible names, or export their definitions as a JSON catalog.
    List {
        /// Restrict to a repository alias, core, or . for the project itself.
        #[clap(long)]
        repository: Option<String>,
        #[clap(long)]
        json: bool,
    },
    /// Show a definition and its reference documentation.
    Inspect {
        name: String,
        #[clap(long)]
        json: bool,
    },
}

/// Commands for independent tooling environments.
#[derive(Debug, Parser)]
pub enum EnvsCommand {
    /// List envs in the project and its direct repositories.
    List,
    /// Show an env definition without building it.
    Inspect {
        env: String,
        /// Print the inspection result as JSON.
        #[clap(long)]
        json: bool,
    },
    /// Build an env and print its resolved image ID.
    Build(EnvBuildArgs),
    /// Build an env and start a fresh shell, or run a command after --.
    Shell {
        #[clap(flatten)]
        build: EnvBuildArgs,
        /// Command to execute instead of /bin/sh.
        #[clap(last = true)]
        command: Vec<std::ffi::OsString>,
    },
}

/// Arguments shared by env construction and shell entry.
#[derive(Debug, clap::Args)]
pub struct EnvBuildArgs {
    /// Local or repository-qualified env name.
    pub env: String,
    /// Image storage backend.
    #[clap(long, value_enum, default_value = "auto")]
    pub storage: crate::config::envs::EnvStorage,
    /// Rebuild Dockerfile instructions without using cached layers.
    #[clap(long)]
    pub no_cache: bool,
}

/// Parameter file arguments for overriding recipe parameters.
#[derive(Debug, clap::Args)]
pub struct ParamFileArgs {
    /// Parameter files to override recipe parameters.
    #[clap(long = "param-file")]
    pub param_files: Vec<PathBuf>,
}

/// Build-time mixin selection arguments.
#[derive(Debug, clap::Args)]
pub struct MixinArgs {
    /// Enable a mixin for this bake in addition to system defaults.
    #[clap(long = "enable-mixin")]
    pub enable_mixins: Vec<String>,
    /// Disable a default mixin for this bake.
    #[clap(long = "disable-mixin")]
    pub disable_mixins: Vec<String>,
    /// Do not enable mixins configured on the system by default.
    #[clap(long)]
    pub no_default_mixins: bool,
}

impl MixinArgs {
    pub fn selection(&self) -> MixinSelection {
        MixinSelection {
            enable: self.enable_mixins.clone(),
            disable: self.disable_mixins.clone(),
            no_default_mixins: self.no_default_mixins,
        }
    }
}

/// Inputs for an isolated rebuild of a release.
#[derive(Debug, clap::Args)]
pub struct ReplayInputs {
    /// Trusted inputs.tar produced by bake system --archive-inputs.
    pub archive: PathBuf,
    /// Directory containing the original project-relative secret paths.
    #[arg(long)]
    pub secrets: Option<PathBuf>,
}

/// The `bake` command.
#[derive(Debug, Parser)]
pub enum BakeCommand {
    /// Execute a rule invocation from a TOML file.
    Rule {
        /// Source timestamp in RFC 3339 format; overrides SOURCE_DATE_EPOCH (default: 0).
        #[clap(long)]
        source_date: Option<jiff::Timestamp>,
        /// Invocation with uses, inputs, parameters, and optional secrets.
        invocation: PathBuf,
        /// Directory in which to publish named outputs.
        output: PathBuf,
    },
    /// Bake and publish a system's artifacts.
    System {
        system: String,
        /// Retain the project, container and resolved inputs in inputs.tar.
        #[arg(long)]
        archive_inputs: bool,
        /// Published artifact to build (repeatable; default: all).
        #[clap(long)]
        artifact: Vec<String>,
        /// Output directory (default: build/<system>).
        #[clap(long)]
        output: Option<PathBuf>,
        /// Disable compression of the predefined pipeline's bundle.
        #[clap(long)]
        disable_compression: bool,
        #[clap(flatten)]
        release: BundleReleaseArgs,
        #[clap(long)]
        source_date: Option<jiff::Timestamp>,
        #[clap(flatten)]
        params: ParamFileArgs,
        #[clap(flatten)]
        mixins: MixinArgs,
    },
    /// Bake an image (deprecated; use bake system).
    Image {
        /// The name of the system to bake.
        system: String,
        /// The output path for the resulting files.
        output: Option<PathBuf>,
        #[clap(flatten)]
        release: ReleaseInfoArgs,
        #[clap(long)]
        source_date: Option<jiff::Timestamp>,
        #[clap(flatten)]
        params: ParamFileArgs,
        #[clap(flatten)]
        mixins: MixinArgs,
    },
    /// Bake a layer.
    Layer {
        /// The architecture to bake the layer for.
        #[clap(long)]
        arch: Architecture,
        /// The name of the layer to bake.
        layer: String,
        #[clap(long)]
        source_date: Option<jiff::Timestamp>,
        #[clap(flatten)]
        params: ParamFileArgs,
    },
    /// Bake a bundle (deprecated; use bake system).
    Bundle {
        /// Source timestamp in RFC 3339 format; overrides SOURCE_DATE_EPOCH (default: 0).
        #[clap(long)]
        source_date: Option<jiff::Timestamp>,
        system: String,
        output: Option<PathBuf>,
        /// Disable compression of the bundle.
        #[clap(flatten)]
        opts: BundleOpts,
        #[clap(flatten)]
        release: BundleReleaseArgs,
        #[clap(flatten)]
        params: ParamFileArgs,
        #[clap(flatten)]
        mixins: MixinArgs,
    },
}

/// The `test` command.
#[derive(Debug, Parser)]
pub struct TestCommand {
    pub workflows: Vec<String>,
    #[clap(flatten)]
    pub params: ParamFileArgs,
}

/// The `cache` command.
#[derive(Debug, Parser)]
pub enum CacheCommand {
    /// Clean the cache.
    Clean,
}

/// The `run` command.
#[derive(Debug, Parser)]
pub struct RunCommand {
    #[clap(flatten)]
    pub release: ReleaseInfoArgs,
    pub system: String,
    #[clap(flatten)]
    pub params: ParamFileArgs,
    #[clap(flatten)]
    pub mixins: MixinArgs,
}

/// Implementation entry points used by repository rules.
#[derive(Debug, Parser)]
pub enum InternalCommand {
    /// Execute a core rule using Bakery's standard rule mounts.
    ExecRule { name: String },
}

/// The `init` command.
#[derive(Debug, Parser)]
pub struct InitCommand {
    /// Template to use.
    pub template: Option<String>,
    /// Git URL of an external template repository.
    ///
    /// When combined with `--template-dir`, the directory is interpreted as a
    /// subdirectory inside the cloned repository.
    #[clap(long)]
    pub template_repo: Option<String>,
    /// Directory with a `rugix-templates.toml` manifest,
    /// or a subdirectory of the template repository when `--template-repo` is used.
    #[clap(long)]
    pub template_dir: Option<PathBuf>,
    /// Revision (tag, branch, or commit) of the template repository.
    #[clap(long, requires = "template_repo")]
    pub template_rev: Option<String>,
}

/// The `bundler` command.
#[derive(Debug, Parser)]
pub struct BundlerCommand {
    #[clap(allow_hyphen_values(true))]
    pub args: Vec<String>,
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;
    use clap::Parser;

    use super::{Args, BakeCommand, Command};

    /// Both bundle-producing commands preserve accepted versions in release metadata.
    #[test]
    fn system_version_sets_release_version() {
        for command in ["system", "bundle"] {
            for version in [
                "42",
                "1.4.2",
                "2026.06.25",
                "20260625071935",
                "1.4.2-rc.1+build.7",
            ] {
                let args = Args::try_parse_from([
                    "rugix-bakery",
                    "bake",
                    command,
                    "device",
                    "--system-version",
                    version,
                ])
                .unwrap();
                let release = match args.cmd {
                    Command::Bake(
                        BakeCommand::System { release, .. } | BakeCommand::Bundle { release, .. },
                    ) => release,
                    _ => panic!("expected bake {command}"),
                };
                assert_eq!(release.system_version.as_deref(), Some(version));
                assert_eq!(
                    release.release_info().system_version.as_deref(),
                    Some(version)
                );
            }
        }
    }

    /// Reject bad versions and conflicting flags while preserving free-form release
    /// labels.
    #[test]
    fn system_version_validation_and_conflict() {
        for command in ["system", "bundle"] {
            let base = ["rugix-bakery", "bake", command, "device"];
            let invalid = Args::try_parse_from(base.into_iter().chain(["--system-version", "v1"]))
                .unwrap_err();
            assert_eq!(invalid.kind(), ErrorKind::ValueValidation);
            assert!(invalid.to_string().contains("expected a numeric version"));

            let conflict = Args::try_parse_from(base.into_iter().chain([
                "--system-version",
                "1",
                "--release-version",
                "label",
            ]))
            .unwrap_err();
            assert_eq!(conflict.kind(), ErrorKind::ArgumentConflict);

            let args =
                Args::try_parse_from(base.into_iter().chain(["--release-version", "v1"])).unwrap();
            let release = match args.cmd {
                Command::Bake(
                    BakeCommand::System { release, .. } | BakeCommand::Bundle { release, .. },
                ) => release,
                _ => panic!("expected bake {command}"),
            };
            assert_eq!(release.system_version, None);
            assert_eq!(
                release.release_info().release_version.as_deref(),
                Some("v1")
            );
        }
    }
}
