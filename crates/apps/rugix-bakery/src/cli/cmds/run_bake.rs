//! The `bake` command.

use std::path::Path;

use reportify::{bail, ResultExt};

use crate::cli::{args, finish_build, load_project};
use crate::oven::{self, LayerBakery};
use crate::BakeryResult;

/// Run the `bake` command.
pub fn run(args: &args::Args, cmd: &args::BakeCommand) -> BakeryResult<()> {
    let mut project = load_project(args)?;
    match cmd {
        args::BakeCommand::System {
            system,
            archive_inputs: _,
            artifact,
            output,
            disable_compression,
            release,
            source_date,
            params,
            mixins,
        } => {
            project.invocation = Some(crate::inputs::archive::Invocation::new(args, cmd)?);
            let overrides = oven::load_parameter_overrides(&params.param_files)?;
            let bundle_overrides = oven::BundleOpts::overrides(*disable_compression);
            let output = output
                .clone()
                .unwrap_or_else(|| Path::new("build").join(system));
            let selection = if artifact.is_empty() {
                oven::ArtifactSelection::All
            } else {
                oven::ArtifactSelection::Names(artifact.clone())
            };
            oven::bake_system(
                &project,
                &release.release_info(),
                system,
                &output,
                source_epoch(source_date)?,
                &overrides,
                &mixins.selection(),
                bundle_overrides.as_ref(),
                &selection,
            )?;
        }
        args::BakeCommand::Rule {
            invocation,
            output,
            source_date,
        } => {
            crate::build::build_invocation(
                &project,
                invocation,
                output,
                source_epoch(source_date)?,
            )?;
        }
        args::BakeCommand::Image {
            system,
            output,
            release,
            source_date,
            params,
            mixins,
        } => {
            let param_overrides = oven::load_parameter_overrides(&params.param_files)?;
            let system_path = Path::new("build").join(system);
            tracing::warn!("bake image is deprecated; use bake system {system}");
            let source_date_epoch = source_epoch(source_date)?;
            oven::bake_system(
                &project,
                &release.release_info(),
                system,
                &system_path,
                source_date_epoch,
                &param_overrides,
                &mixins.selection(),
                None,
                &oven::ArtifactSelection::Exclude(vec![
                    "system.rugixb".into(),
                    "system.rugixb-hash".into(),
                ]),
            )?;
            if !system_path.join("system.img").is_file() {
                bail!("bake image requires a published system.img file");
            }
            if let Some(output) = output {
                crate::build::copy_file(&system_path.join("system.img"), output)?;
            }
        }
        args::BakeCommand::Layer {
            layer,
            arch,
            source_date,
            params,
        } => {
            let param_overrides = oven::load_parameter_overrides(&params.param_files)?;
            let source_date_epoch = source_epoch(source_date)?;
            LayerBakery::new(&project, *arch, &param_overrides)
                .bake_root(layer, source_date_epoch)?;
        }
        args::BakeCommand::Bundle {
            source_date,
            system,
            output,
            opts,
            release,
            params,
            mixins,
        } => {
            tracing::warn!("bake bundle is deprecated; use bake system {system}");
            let param_overrides = oven::load_parameter_overrides(&params.param_files)?;
            let system_path = Path::new("build").join(system);
            oven::bake_system(
                &project,
                &release.release_info(),
                system,
                &system_path,
                source_epoch(source_date)?,
                &param_overrides,
                &mixins.selection(),
                Some(opts),
                &oven::ArtifactSelection::All,
            )?;
            let output = output
                .clone()
                .unwrap_or_else(|| system_path.join("system.rugixb"));
            let hash = oven::bake_bundle(&system_path, &output)?;
            println!("{hash}");
            let hash_output = output.with_extension("rugixb-hash");
            std::fs::write(&hash_output, hash.to_string())
                .whatever("unable to write bundle hash")?;
        }
    }
    finish_build(&project, args)
}

/// Reject dates before the Unix epoch rather than wrapping them to unsigned seconds.
fn source_epoch(date: &Option<jiff::Timestamp>) -> BakeryResult<Option<u64>> {
    date.map(|date| {
        u64::try_from(date.as_second()).whatever("source date must not precede the Unix epoch")
    })
    .transpose()
}
