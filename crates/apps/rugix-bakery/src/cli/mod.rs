//! Implementation of the CLI.

use std::path::PathBuf;

use reportify::ResultExt;
use tracing::info;

use crate::project::{ProjectLoader, ProjectRef};
use crate::BakeryResult;

mod cmds;
mod completions;

pub mod args;

pub(crate) mod status;

/// Run Rugix Bakery with the provided command line arguments.
pub fn run(args: args::Args) -> BakeryResult<()> {
    if (args.lock || args.frozen) && !builds_project(&args) {
        reportify::bail!("--lock and --frozen require bake, run or test");
    }
    match &args.cmd {
        args::Command::CheckRelease { directory } => crate::compliance::check_release(directory),
        args::Command::Rebuild { inputs, output } => crate::inputs::archive::replay(
            inputs,
            crate::inputs::archive::Replay::Rebuild(output.as_deref()),
        ),
        args::Command::Reproduce(inputs) => {
            crate::inputs::archive::replay(inputs, crate::inputs::archive::Replay::Verify)
        }
        args::Command::Completions { shell } => completions::print(*shell),
        args::Command::Internal(args::InternalCommand::ExecRule { name }) => {
            crate::rules::execute(name)
        }
        args::Command::Bake(cmd) => cmds::run_bake::run(&args, cmd),
        args::Command::Envs(cmd) => cmds::run_envs::run(&args, cmd),
        args::Command::Rules(cmd) => {
            cmds::run_catalog::run(&args, cmd, crate::config::catalog::DefinitionKind::Rule)
        }
        args::Command::Recipes(cmd) => {
            cmds::run_catalog::run(&args, cmd, crate::config::catalog::DefinitionKind::Recipe)
        }
        args::Command::Layers(cmd) => {
            cmds::run_catalog::run(&args, cmd, crate::config::catalog::DefinitionKind::Layer)
        }
        args::Command::Test(cmd) => cmds::run_test::run(&args, cmd),
        args::Command::Run(cmd) => cmds::run_run::run(&args, cmd),
        args::Command::List(cmd) => cmds::run_list::run(&args, cmd),
        args::Command::Pull => cmds::run_pull::run(&args),
        args::Command::Init(cmd) => cmds::run_init::run(cmd),
        args::Command::Shell => cmds::run_shell::run(),
        args::Command::Bundler(cmd) => cmds::run_bundler::run(cmd),
        args::Command::Cache(cmd) => cmds::run_cache::run(&args, cmd),
    }
}

/// Get the current working directory.
fn current_dir() -> BakeryResult<PathBuf> {
    std::env::current_dir().whatever("unable to get current working directory")
}

fn builds_project(args: &args::Args) -> bool {
    matches!(
        args.cmd,
        args::Command::Bake(_) | args::Command::Test(_) | args::Command::Run(_)
    )
}

/// Track each build variant separately so a partial build cannot prune another's inputs.
fn finish_build(project: &ProjectRef, args: &args::Args) -> BakeryResult<()> {
    use args::{BakeCommand, Command};

    let Some(inputs) = &project.inputs else {
        return Ok(());
    };
    fn path_name(path: &std::path::Path) -> BakeryResult<&str> {
        path.to_str()
            .ok_or_else(|| reportify::whatever!("invalid build path {path:?}"))
    }
    let mut target = url::form_urlencoded::Serializer::new(String::new());
    target.append_pair("host", std::env::consts::ARCH);
    if let Some(config) = &args.config {
        target.append_pair("config", path_name(config)?);
    }
    let (params, mixins) = match &args.cmd {
        Command::Bake(BakeCommand::System {
            system,
            artifact,
            params,
            mixins,
            ..
        }) => {
            target.append_pair("system", system);
            for name in artifact.iter().collect::<std::collections::BTreeSet<_>>() {
                target.append_pair("artifact", name);
            }
            (Some(params), Some(mixins))
        }
        Command::Bake(BakeCommand::Image {
            system,
            params,
            mixins,
            ..
        }) => {
            target.append_pair("image", system);
            (Some(params), Some(mixins))
        }
        Command::Bake(BakeCommand::Bundle {
            system,
            params,
            mixins,
            ..
        }) => {
            target.append_pair("bundle", system);
            (Some(params), Some(mixins))
        }
        Command::Bake(BakeCommand::Layer {
            layer,
            arch,
            params,
            ..
        }) => {
            target
                .append_pair("layer", layer)
                .append_pair("arch", arch.as_str());
            (Some(params), None)
        }
        Command::Bake(BakeCommand::Rule { invocation, .. }) => {
            target.append_pair("rule", path_name(invocation)?);
            (None, None)
        }
        Command::Run(run) => {
            target.append_pair("run", &run.system);
            (Some(&run.params), Some(&run.mixins))
        }
        Command::Test(test) => {
            target.append_key_only("test");
            for workflow in &test.workflows {
                target.append_pair("workflow", workflow);
            }
            (Some(&test.params), None)
        }
        _ => unreachable!("only builds track input targets"),
    };
    if let Some(params) = params {
        for path in &params.param_files {
            target.append_pair("params", path_name(path)?);
        }
    }
    if let Some(mixins) = mixins {
        for name in &mixins.enable_mixins {
            target.append_pair("enable", name);
        }
        for name in &mixins.disable_mixins {
            target.append_pair("disable", name);
        }
        if mixins.no_default_mixins {
            target.append_key_only("no-default-mixins");
        }
    }
    inputs.finish(target.finish().into())
}

/// Load the project from the current working directory.
fn load_project(args: &args::Args) -> BakeryResult<ProjectRef> {
    let current_dir =
        std::env::current_dir().whatever("unable to get current working directory")?;

    let project_identity = std::env::var("RUGIX_HOST_PROJECT_DIR")
        .unwrap_or_else(|_| current_dir.to_string_lossy().into_owned());
    let mut project = ProjectLoader::current_dir()?
        .with_config_file(args.config.as_deref())
        .with_local_id(project_identity.as_bytes())
        .load()?;
    let archive = matches!(
        args.cmd,
        args::Command::Bake(args::BakeCommand::System {
            archive_inputs: true,
            ..
        })
    );
    if builds_project(args)
        && (args.lock
            || args.frozen
            || archive
            || crate::inputs::exists(&project.dir().join(crate::inputs::LOCK))?)
    {
        let session = crate::inputs::Session::open(project.dir(), args.frozen, archive)?;
        session.pin_runtime()?;
        project.inputs = Some(std::sync::Arc::new(session));
    }
    let dev_mode = std::env::var("RUGIX_DEV")
        .map(|dev| dev != "false")
        .unwrap_or(false);
    let bakery_image = std::env::var("RUGIX_BAKERY_IMAGE").ok();
    if let Some(bakery_image) = &bakery_image {
        let image_tag = current_dir.join(".rugix/docker-image");
        if !dev_mode {
            if image_tag.exists() {
                let cache_image =
                    std::fs::read_to_string(image_tag).whatever("unable to read image tag")?;
                if cache_image.trim() != bakery_image.trim() {
                    let _guard = if project.inputs.is_none() {
                        Some(crate::inputs::exclusive(&current_dir)?)
                    } else {
                        None
                    };
                    info!("clearing build caches from an older Bakery image");
                    for entry in std::fs::read_dir(current_dir.join(".rugix"))
                        .whatever("unable to list caches")?
                    {
                        let entry = entry.whatever("unable to inspect cache")?;
                        if entry.file_name() == "inputs" || entry.file_name() == "inputs.lock" {
                            continue;
                        }
                        if entry
                            .file_type()
                            .whatever("unable to inspect cache type")?
                            .is_dir()
                        {
                            std::fs::remove_dir_all(entry.path())
                        } else {
                            std::fs::remove_file(entry.path())
                        }
                        .whatever("unable to clear outdated build cache")?;
                    }
                }
            }
        }
    }
    std::fs::create_dir_all(current_dir.join(".rugix"))
        .whatever("unable to create `.rugix` directory")?;
    if let Some(bakery_image) = &bakery_image {
        let image_tag = current_dir.join(".rugix/docker-image");
        std::fs::write(image_tag, bakery_image).whatever("unable to write Docker image tag")?;
    }
    if args.config.is_none() {
        let systems = project
            .config()
            .systems
            .iter()
            .flat_map(|systems| systems.keys());
        completions::cache(&current_dir, "systems", systems);
    }
    Ok(project)
}
