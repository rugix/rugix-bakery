//! The `test` command.

use std::ffi::OsStr;
use std::fs;

use reportify::ResultExt;

use crate::cli::{args, finish_build, load_project};
use crate::{oven, tester, BakeryResult};

/// Run the `test` command.
pub fn run(args: &args::Args, cmd: &args::TestCommand) -> BakeryResult<()> {
    let project = load_project(args)?;
    let param_overrides = oven::load_parameter_overrides(&cmd.params.param_files)?;
    let mut workflows = Vec::new();
    if cmd.workflows.is_empty() {
        let mut read_dir = fs::read_dir(project.dir().join("tests"))
            .whatever("unable to scan for test workflows")?;
        while let Some(entry) = read_dir.next() {
            let entry = entry.whatever("unable to read entry")?;
            let path = entry.path();
            if path.extension() == Some(OsStr::new("toml")) {
                workflows.push(path);
            }
        }
    } else {
        for name in &cmd.workflows {
            workflows.push(
                project
                    .dir()
                    .join("tests")
                    .join(name)
                    .with_extension("toml"),
            );
        }
    };
    for workflow in &workflows {
        tester::main(&project, &workflow, &param_overrides)?;
        rugix_cli::force_redraw();
    }
    finish_build(&project, args)
}
