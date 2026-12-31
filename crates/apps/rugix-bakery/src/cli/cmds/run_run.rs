//! The `run` command.

use std::path::Path;
use std::time::Duration;

use crate::utils::cancel::block_on;
use reportify::ResultExt;
use tempfile::TempDir;
use tracing::info;

use crate::cli::{args, finish_build, load_project};
use crate::config::tests::SystemConfig;
use crate::tester::qemu;
use crate::{oven, BakeryResult};

/// Run the `run` command.
pub fn run(args: &args::Args, cmd: &args::RunCommand) -> BakeryResult<()> {
    let project = load_project(args)?;
    let param_overrides = oven::load_parameter_overrides(&cmd.params.param_files)?;

    let output = Path::new("build").join(&cmd.system);
    oven::bake_system(
        &project,
        &cmd.release.release_info(),
        &cmd.system,
        &output,
        None,
        &param_overrides,
        &cmd.mixins.selection(),
        None,
        &oven::ArtifactSelection::Exclude(vec![
            "system.rugixb".into(),
            "system.rugixb-hash".into(),
        ]),
    )
    .whatever("error baking system")?;

    finish_build(&project, args)?;
    let image_path = output.join("system.img");

    let tempdir = TempDir::new().whatever("unable to create temporary directory")?;

    let temp_img = tempdir.path().join("system.img");

    // We copy the image such that new builds do not corrupt the VM.
    std::fs::copy(&image_path, &temp_img).whatever("unable to copy image")?;

    let image_path = temp_img;

    let architecture = project
        .config()
        .resolve_system_config(&cmd.system)?
        .architecture;
    let system = SystemConfig {
        system: cmd.system.clone().into(),
        disk_size: None,
        ssh: None,
    };

    drop(project);
    block_on(async {
        let _vm = qemu::start(architecture, &image_path.to_string_lossy(), &system).await?;

        info!("VM started");

        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }

        #[expect(unreachable_code)]
        BakeryResult::Ok(())
    })??;

    Ok(())
}
