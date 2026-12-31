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
    let products = config
        .bundle
        .as_ref()
        .and_then(|bundle| bundle.products.clone());
    let inputs = planner.release(&layer, config.architecture, release, products, system);
    let context_artifact = inputs["context"].clone();
    let mut pipeline = if config.target.is_some() || config.image.is_some() {
        super::pipeline::plan(&mut planner, inputs.clone(), config, bundle_options)
    } else {
        BTreeMap::new()
    };
    if let Some(licenses) = &config.licenses {
        let reports = planner.core_rule(
            "debian-licenses",
            BTreeMap::from([
                ("rootfs".into(), inputs["rootfs"].clone()),
                ("evidence".into(), inputs["evidence"].clone()),
                ("config".into(), Artifact::json(licenses)?),
            ]),
            BTreeMap::new(),
        )?;
        pipeline.insert("licenses.json".into(), reports["licenses"].clone());
        pipeline.insert("notices.txt".into(), reports["notices"].clone());
    }
    if let Some(sources) = &config.sources {
        let archive = super::pipeline::plan_sources(&mut planner, &inputs, config, sources)?;
        pipeline.insert("sources.tar".into(), archive);
    }
    let mut outputs = planner.system_graph(config, inputs, pipeline)?;
    outputs.insert("build-context.json".into(), context_artifact);
    selection.select(&mut outputs)?;
    let plan = planner.finish(outputs);
    let mut executor = Executor::for_project(project, context)?;
    let mut artifacts = executor.execute(&plan)?;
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
    build::publish(&artifacts, output, project.dir())
}
