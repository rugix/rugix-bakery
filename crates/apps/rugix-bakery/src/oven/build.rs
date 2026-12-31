//! Build and publish image assembly from a graph containing its layers.

use reportify::ResultExt;
use std::collections::BTreeMap;
use std::path::Path;

use crate::build::{self, Artifact, ExecutionContext, Executor, Planner};
use crate::config::systems::SystemConfig;
use crate::oven::system::ReleaseInfo;
use crate::project::ProjectRef;
use crate::BakeryResult;

/// Execute layers, release metadata, and image rules in one graph.
#[tracing::instrument(skip_all)]
pub fn assemble(
    project: &ProjectRef,
    mut planner: Planner,
    layer: BTreeMap<sidex::types::Str, Artifact>,
    config: &SystemConfig,
    bundle_options: Option<&super::BundleOpts>,
    release: &ReleaseInfo,
    system: &str,
    output: &Path,
    context: ExecutionContext,
    selection: &super::ArtifactSelection,
) -> BakeryResult<()> {
    let mut expanded;
    let enabled = config
        .compliance
        .as_ref()
        .is_some_and(|c| c.enabled.unwrap_or(true));
    let config = if enabled {
        expanded = config.clone();
        expanded.components.get_or_insert_default();
        expanded.licenses.get_or_insert_default();
        expanded.sources.get_or_insert_default();
        &expanded
    } else {
        config
    };
    let products = config
        .bundle
        .as_ref()
        .and_then(|bundle| bundle.products.clone());
    let inputs = planner.release(&layer, config.architecture, release, products, system);
    let context_artifact = inputs["context"].clone();
    let pipeline = if config.target.is_some() || config.image.is_some() {
        super::pipeline::plan(&mut planner, inputs.clone(), config, bundle_options)
    } else {
        BTreeMap::new()
    };
    let mut outputs = planner.system_graph(config, inputs, pipeline)?;
    outputs.insert("build-context.json".into(), context_artifact);
    let report = outputs.get("compliance.json").cloned();
    selection.select(&mut outputs)?;
    let check = enabled
        && (outputs.contains_key("compliance.json") || outputs.contains_key("compliance.html"));
    let internal = check && !outputs.contains_key("compliance.json");
    if internal {
        outputs.insert(
            "compliance.json".into(),
            report.expect("compliance enabled"),
        );
    }
    let plan = planner.finish(outputs);
    let mut executor = Executor::for_project(project, context)?;
    let mut artifacts = executor.execute(&plan)?;
    let result = if check {
        crate::compliance::enforce(&artifacts["compliance.json"])
    } else {
        Ok(())
    };
    if internal {
        artifacts.remove("compliance.json");
    }
    let records = tempfile::tempdir().whatever("unable to stage build records")?;
    if let Some(invocation) = &project.invocation {
        invocation.publish(
            project,
            system,
            config.architecture.as_str(),
            context.source_date_epoch,
            records.path(),
            &mut artifacts,
        )?;
    }
    build::publish(&artifacts, output, project.dir())?;
    result
}
