//! Translate familiar system configuration into ordinary core rule invocations.
//!
//! BSP layouts and partition capacities can depend on layer outputs. Deferred
//! expansion reads those artifacts and adds nodes to the same execution session.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reportify::{bail, whatever, ResultExt};
use rugix_disk::PartitionTable;
use sidex::types::Str;

use crate::build::{Artifact, ArtifactLocation, Plan, Planner};
use crate::config::images::{Filesystem, ImageLayout};
use crate::config::recipes::ParameterValue;
use crate::config::rules::ArtifactKind;
use crate::config::systems::{Architecture, GrubSource, SystemConfig, Target};
use crate::project::repositories::ProjectRepositories;
use crate::BakeryResult;

use super::{system, targets, BundleOpts};

#[derive(Clone)]
struct Pipeline {
    repositories: Arc<ProjectRepositories>,
    config: SystemConfig,
    bundle: Option<BundleOpts>,
}

/// Append the predefined pipeline without executing layers outside the graph.
pub fn plan(
    planner: &mut Planner,
    inputs: BTreeMap<Str, Artifact>,
    config: &SystemConfig,
    bundle: Option<&BundleOpts>,
) -> BTreeMap<Str, Artifact> {
    let pipeline = Pipeline {
        repositories: planner.repositories.clone(),
        config: config.clone(),
        bundle: bundle.cloned(),
    };
    let outputs = pipeline.output_kinds();
    planner.defer(inputs, outputs, move |inputs, needed| {
        let pipeline = pipeline.for_outputs(needed);
        pipeline.resolve_layout(inputs)
    })
}

/// Keep evidence outputs independently selectable, including on custom systems.
pub fn plan_evidence(
    planner: &mut Planner,
    inputs: &BTreeMap<Str, Artifact>,
    config: &SystemConfig,
    records: BTreeMap<PathBuf, Artifact>,
    pipeline: &mut BTreeMap<Str, Artifact>,
) -> BakeryResult<()> {
    let records = directory(records);
    let common = BTreeMap::from([
        ("rootfs".into(), inputs["rootfs"].clone()),
        ("records".into(), records),
    ]);
    let parameters = BTreeMap::new();
    if let Some(licenses) = &config.licenses {
        let mut bindings = common.clone();
        bindings.insert("config".into(), Artifact::json(licenses)?);
        bindings.insert("evidence".into(), inputs["evidence"].clone());
        let reports = planner.core_rule("debian-licenses", bindings, parameters.clone())?;
        pipeline.insert("licenses.json".into(), reports["licenses"].clone());
        pipeline.insert("notices.txt".into(), reports["notices"].clone());
    }
    if let Some(sources) = &config.sources {
        let mut bindings = common.clone();
        bindings.insert("config".into(), Artifact::json(sources)?);
        let reports = planner.core_rule("debian-sources", bindings, parameters.clone())?;
        pipeline.insert("sources.tar".into(), reports["archive"].clone());
    }
    if config.components.is_some() {
        let mut bindings = common;
        bindings.insert("context".into(), inputs["context"].clone());
        let reports = planner.core_rule("components", bindings, parameters)?;
        for (key, name) in [
            ("inventory", "components.json"),
            ("spdx", "sbom.spdx.json"),
            ("cyclonedx", "sbom.cdx.json"),
            ("bundle-spdx", "bundle.spdx.json"),
            ("bundle-cyclonedx", "bundle.cdx.json"),
        ] {
            pipeline.insert(name.into(), reports[key].clone());
        }
    }
    if let Some(policy) = config
        .compliance
        .as_ref()
        .filter(|c| c.enabled.unwrap_or(true))
    {
        let mut trees = BTreeMap::from([
            ("rootfs".into(), inputs["rootfs"].clone()),
            ("inventory".into(), pipeline["components.json"].clone()),
        ]);
        for tree in ["boot", "config"] {
            let artifact = pipeline
                .remove(format!("audit-{tree}").as_str())
                .unwrap_or_else(|| inputs[tree].clone());
            trees.insert(tree.into(), artifact);
        }
        let files = planner.core_rule("compliance-files", trees, BTreeMap::new())?;
        pipeline.insert("files.json".into(), files["files"].clone());
        let mut evidence = BTreeMap::from([(
            PathBuf::from("build-context.json"),
            inputs["context"].clone(),
        )]);
        for name in crate::compliance::EVIDENCE {
            evidence.insert(PathBuf::from(name), pipeline[name].clone());
        }
        let report = planner.core_rule(
            "compliance-report",
            BTreeMap::from([
                ("evidence".into(), directory(evidence)),
                ("policy".into(), Artifact::json(policy)?),
            ]),
            BTreeMap::new(),
        )?;
        pipeline.insert("compliance.json".into(), report["json"].clone());
        pipeline.insert("compliance.html".into(), report["html"].clone());
    }
    Ok(())
}

/// Follow actual output dependencies through expanded graph rules. This excludes
/// unused branches and sees resolved parameters even inside project wrappers.
pub fn boot_components(
    config: &SystemConfig,
    planner: &Planner,
    published: &BTreeMap<Str, Artifact>,
) -> String {
    use crate::build::Task;
    let mut names = BTreeSet::new();
    match config.target {
        Some(Target::GenericGrubEfi) if grub_source(config) == GrubSource::Bakery => {
            names.insert("grub");
        }
        Some(Target::RpiUboot) => names.extend(["u-boot", "raspberrypi-firmware"]),
        _ => (),
    }
    let mut pending: Vec<_> = published.values().collect();
    let mut visited = BTreeSet::new();
    let core = planner.repositories[planner.repositories.core_repository]
        .source
        .dir
        .join("rules");
    while let Some(artifact) = pending.pop() {
        match &artifact.source {
            ArtifactLocation::Tree(entries) => pending.extend(entries.values()),
            ArtifactLocation::Select { source, .. } | ArtifactLocation::Unpack(source) => {
                pending.push(source)
            }
            ArtifactLocation::Output { task, .. } if visited.insert(*task) => {
                let Task::Run(run) = &planner.plan.tasks[*task] else {
                    continue;
                };
                pending.extend(run.inputs.values());
                if run.directory == core.join("rpi-u-boot") {
                    names.insert("u-boot");
                }
                let Some(ParameterValue::String(source)) = run.parameters.get("source") else {
                    continue;
                };
                if source != "bakery" {
                    continue;
                }
                if run.directory == core.join("systemd-boot") {
                    names.insert("systemd-boot");
                }
                if run.directory == core.join("efi-stub") {
                    names.insert("efi-stub");
                }
                if run.directory == core.join("grub-efi") {
                    names.insert("grub");
                }
            }
            _ => (),
        }
    }
    names.into_iter().collect::<Vec<_>>().join(" ")
}

impl Pipeline {
    /// Omit bundle planning when only independent pipeline outputs are needed.
    fn for_outputs(&self, needed: &BTreeSet<Str>) -> Self {
        let mut pipeline = self.clone();
        if !needed.contains("bundle") && !needed.contains("hash") {
            pipeline.bundle = None;
        }
        pipeline
    }

    fn output_kinds(&self) -> BTreeMap<Str, ArtifactKind> {
        let mut outputs = BTreeMap::from([
            ("image".into(), ArtifactKind::File),
            ("filesystems".into(), ArtifactKind::Directory),
            ("artifacts".into(), ArtifactKind::Directory),
            ("bsp".into(), ArtifactKind::Directory),
            ("system-build-info.json".into(), ArtifactKind::File),
            ("sbom.spdx.json".into(), ArtifactKind::File),
            ("sbom.cdx.json".into(), ArtifactKind::File),
        ]);
        if self
            .config
            .compliance
            .as_ref()
            .is_some_and(|c| c.enabled.unwrap_or(true))
        {
            outputs.insert("audit-boot".into(), ArtifactKind::Directory);
            outputs.insert("audit-config".into(), ArtifactKind::Directory);
        }
        if self.bundle.is_some() {
            outputs.insert("bundle".into(), ArtifactKind::File);
            outputs.insert("hash".into(), ArtifactKind::File);
        }
        outputs
    }

    fn resolve_layout(&self, paths: &BTreeMap<Str, PathBuf>) -> BakeryResult<Plan> {
        let mut planner = Planner::new(self.repositories.clone())?;
        let layout = if let Some(layout) = self
            .config
            .image
            .as_ref()
            .and_then(|image| image.layout.clone())
        {
            layout
        } else if matches!(self.config.target, Some(Target::Bsp)) {
            system::bsp_to_image_layout(&system::load_bsp_config(
                &paths["bsp"].join("rugix-bsp.toml"),
            )?)
        } else {
            self.config
                .target
                .as_ref()
                .and_then(|target| {
                    targets::get_default_layout(
                        target,
                        self.config
                            .options
                            .as_ref()
                            .and_then(|options| options.use_squashfs.as_ref()),
                    )
                })
                .ok_or_else(|| whatever!("image layout needs to be specified"))?
        };
        let pipeline = self.clone();
        let mut inputs = path_artifacts(paths)?;
        let bootloader = self.plan_bootloader(&mut planner, &inputs["rootfs"])?;
        let initialized = planner.core_rule(
            "initialize-boot",
            BTreeMap::from([
                ("boot".into(), inputs["boot"].clone()),
                ("config".into(), inputs["config"].clone()),
                ("bootloader".into(), bootloader),
            ]),
            BTreeMap::from([(
                "target".into(),
                ParameterValue::String(
                    target_name(self.config.target.as_ref().unwrap_or(&Target::Unknown)).into(),
                ),
            )]),
        )?;
        inputs.insert("boot".into(), initialized["boot"].clone());
        inputs.insert("config".into(), initialized["config"].clone());
        let mut roots = BTreeMap::new();
        for root in layout
            .partitions
            .iter()
            .flatten()
            .filter_map(|partition| partition.root.as_deref())
        {
            validate_root(root)?;
            let first = Path::new(root)
                .components()
                .next()
                .expect("root was validated")
                .as_os_str()
                .to_str()
                .expect("configuration is UTF-8");
            roots.insert(
                PathBuf::from(first),
                match first {
                    "boot" => inputs["boot"].clone(),
                    "config" => inputs["config"].clone(),
                    _ => select(
                        inputs["layer"].clone(),
                        &format!("roots/{first}"),
                        ArtifactKind::Directory,
                    )?,
                },
            );
        }
        let disk = planner.core_rule(
            "image-layout",
            BTreeMap::from([
                ("layout".into(), Artifact::json(&layout)?),
                ("layer".into(), inputs["layer"].clone()),
                ("roots".into(), directory(roots)),
            ]),
            BTreeMap::from([(
                "size".into(),
                integer(
                    self.config
                        .image
                        .as_ref()
                        .and_then(|image| image.size)
                        .map_or(0, |size| size.get()),
                )?,
            )]),
        )?;
        inputs.insert("image".into(), disk["image"].clone());
        let outputs = planner.defer(inputs, self.output_kinds(), move |inputs, needed| {
            let pipeline = pipeline.for_outputs(needed);
            pipeline.populate(inputs, &layout)
        });
        Ok(planner.finish(outputs))
    }

    /// Plan the bootloader files that the target needs on the configuration partition.
    fn plan_bootloader(&self, planner: &mut Planner, rootfs: &Artifact) -> BakeryResult<Artifact> {
        let architecture = self.config.architecture;
        let mut parameters = BTreeMap::from([(
            "architecture".into(),
            ParameterValue::String(architecture.as_str().into()),
        )]);
        match self.config.target {
            Some(Target::GenericGrubEfi) => {
                let path = match architecture {
                    Architecture::Amd64 => "EFI/BOOT/BOOTX64.efi",
                    Architecture::Arm64 => "EFI/BOOT/BOOTAA64.efi",
                    _ => bail!(
                        "no GRUB support for architecture `{}`",
                        architecture.as_str()
                    ),
                };
                let mut inputs = BTreeMap::new();
                let source = match grub_source(&self.config) {
                    GrubSource::Bakery => "bakery",
                    GrubSource::Rootfs => {
                        inputs.insert("rootfs".into(), rootfs.clone());
                        "rootfs"
                    }
                };
                parameters.insert("source".into(), ParameterValue::String(source.into()));
                let grub = planner.core_rule("grub-efi", inputs, parameters)?;
                Ok(directory(BTreeMap::from([(
                    PathBuf::from(path),
                    grub["image"].clone(),
                )])))
            }
            Some(Target::RpiUboot) => {
                let uboot = planner.core_rule("rpi-u-boot", BTreeMap::new(), parameters)?;
                Ok(uboot["files"].clone())
            }
            _ => Ok(directory(BTreeMap::new())),
        }
    }

    fn populate(&self, paths: &BTreeMap<Str, PathBuf>, layout: &ImageLayout) -> BakeryResult<Plan> {
        let mut planner = Planner::new(self.repositories.clone())?;
        let inputs = path_artifacts(paths)?;
        let table = PartitionTable::read(&paths["image"])
            .whatever("unable to read resolved disk geometry")?;
        let boot = planner.core_rule(
            "prepare-boot",
            BTreeMap::from([
                ("boot".into(), inputs["boot"].clone()),
                ("image".into(), inputs["image"].clone()),
            ]),
            BTreeMap::from([(
                "target".into(),
                ParameterValue::String(
                    target_name(self.config.target.as_ref().unwrap_or(&Target::Unknown)).into(),
                ),
            )]),
        )?;
        let mut filesystems = BTreeMap::new();
        let mut partition_images = BTreeMap::new();
        for (specification, partition) in layout.partitions.iter().flatten().zip(&table.partitions)
        {
            let Some(filesystem) = &specification.filesystem else {
                continue;
            };
            let tree = match specification.root.as_deref() {
                Some(root) => root_tree(&inputs, &boot, root)?,
                None => directory(BTreeMap::new()),
            };
            let mut parameters = BTreeMap::new();
            let capacity = table.blocks_to_bytes(partition.size).get();
            let name = match filesystem {
                Filesystem::Ext4(options) => {
                    parameters.insert("size".into(), integer(capacity)?);
                    parameters.insert(
                        "mkfs-options".into(),
                        shell_options(options.additional_options.as_deref())?,
                    );
                    let archive_parameters = options
                        .clamp_mtime
                        .map(|time| {
                            (
                                "clamp-mtime".into(),
                                ParameterValue::String(time.to_string().into()),
                            )
                        })
                        .into_iter()
                        .collect();
                    let archive = planner.core_rule(
                        "archive-tree",
                        BTreeMap::from([("tree".into(), tree.clone())]),
                        archive_parameters,
                    )?;
                    filesystems.insert(
                        PathBuf::from(format!("partition-{}.tar", partition.number)),
                        archive["archive"].clone(),
                    );
                    "image-ext4"
                }
                Filesystem::Fat32 => {
                    parameters.insert("size".into(), integer(capacity)?);
                    "image-fat"
                }
                Filesystem::Squashfs(options) => {
                    parameters.insert("compression".into(), ParameterValue::String("gzip".into()));
                    let mut args = options
                        .additional_options
                        .as_deref()
                        .unwrap_or_default()
                        .to_vec();
                    if options.no_compression.unwrap_or(false) {
                        args.extend(["-noI", "-noD", "-noF", "-noX"].map(Str::from));
                    }
                    parameters.insert("mkfs-options".into(), shell_options(Some(&args))?);
                    "image-squashfs"
                }
            };
            let result =
                planner.core_rule(name, BTreeMap::from([("tree".into(), tree)]), parameters)?;
            filesystems.insert(
                PathBuf::from(format!("partition-{}.img", partition.number)),
                result["image"].clone(),
            );
            partition_images.insert(
                PathBuf::from(partition.number.to_string()),
                result["image"].clone(),
            );
        }
        let image = planner.core_rule(
            "assemble-disk",
            BTreeMap::from([
                ("image".into(), inputs["image"].clone()),
                ("partitions".into(), directory(partition_images)),
            ]),
            BTreeMap::new(),
        )?;
        let sbom = planner.core_rule(
            "sbom",
            BTreeMap::from([
                ("tree".into(), inputs["rootfs"].clone()),
                ("context".into(), inputs["context"].clone()),
            ]),
            BTreeMap::new(),
        )?;
        let filesystem_tree = directory(filesystems.clone());
        let mut outputs = BTreeMap::from([
            ("image".into(), image["image"].clone()),
            ("filesystems".into(), filesystem_tree.clone()),
            ("artifacts".into(), inputs["artifacts"].clone()),
            ("bsp".into(), inputs["bsp"].clone()),
            (
                "system-build-info.json".into(),
                select(
                    inputs["rootfs"].clone(),
                    "etc/rugix/system-build-info.json",
                    ArtifactKind::File,
                )?,
            ),
            ("sbom.spdx.json".into(), sbom["spdx"].clone()),
            ("sbom.cdx.json".into(), sbom["cyclonedx"].clone()),
        ]);
        if self
            .config
            .compliance
            .as_ref()
            .is_some_and(|c| c.enabled.unwrap_or(true))
        {
            outputs.insert("audit-boot".into(), boot["boot"].clone());
            outputs.insert("audit-config".into(), inputs["config"].clone());
        }
        if let Some(options) = &self.bundle {
            let target = self.config.target.as_ref().unwrap_or(&Target::Unknown);
            let manifest = match target {
                Target::GenericGrubEfi => super::standard_bundle_config(options, 4),
                Target::RpiTryboot | Target::RpiUboot => {
                    super::standard_bundle_config(options, if table.is_gpt() { 4 } else { 5 })
                }
                Target::Bsp => super::bsp_bundle_config(paths["layer"].as_path(), options)?,
                Target::Unknown => bail!("cannot bake bundles for unknown targets"),
            };
            let mut payloads = filesystems;
            if matches!(target, Target::Bsp) {
                let bsp = system::load_bsp_config(&paths["bsp"].join("rugix-bsp.toml"))?;
                for payload in bsp.bundle.iter().flat_map(|bundle| &bundle.payloads) {
                    if let Some(file) = &payload.file {
                        if payload.partition.is_some() {
                            bail!("BSP payload must select either a partition or a file");
                        }
                        let source = select(inputs["artifacts"].clone(), file, ArtifactKind::File)?;
                        if payloads
                            .insert(PathBuf::from(file.as_str()), source)
                            .is_some()
                        {
                            bail!("BSP file payload collides with a partition artifact");
                        }
                    }
                }
            }
            let bundle = planner.core_rule(
                "bundle-rugix",
                BTreeMap::from([
                    (
                        "manifest".into(),
                        Artifact {
                            kind: ArtifactKind::File,
                            source: ArtifactLocation::Inline(
                                toml::to_string(&manifest)
                                    .whatever("unable to encode bundle manifest")?
                                    .into_bytes(),
                            ),
                        },
                    ),
                    ("payloads".into(), directory(payloads)),
                ]),
                BTreeMap::new(),
            )?;
            outputs.insert("bundle".into(), bundle["bundle"].clone());
            outputs.insert("hash".into(), bundle["hash"].clone());
        }
        Ok(planner.finish(outputs))
    }
}

/// Nested boot/config roots must use the same prepared trees as layout sizing.
fn root_tree(
    inputs: &BTreeMap<Str, Artifact>,
    boot: &BTreeMap<Str, Artifact>,
    root: &str,
) -> BakeryResult<Artifact> {
    let path = Path::new(root);
    for (name, source) in [("boot", &boot["boot"]), ("config", &inputs["config"])] {
        if let Ok(relative) = path.strip_prefix(name) {
            return if relative.as_os_str().is_empty() {
                Ok(source.clone())
            } else {
                select(
                    source.clone(),
                    relative.to_str().expect("configuration paths are UTF-8"),
                    ArtifactKind::Directory,
                )
            };
        }
    }
    select(
        inputs["layer"].clone(),
        &format!("roots/{root}"),
        ArtifactKind::Directory,
    )
}

fn path_artifacts(paths: &BTreeMap<Str, PathBuf>) -> BakeryResult<BTreeMap<Str, Artifact>> {
    paths
        .iter()
        .map(|(name, path)| Ok((name.clone(), Artifact::from_path(path)?)))
        .collect()
}

fn directory(entries: BTreeMap<PathBuf, Artifact>) -> Artifact {
    Artifact {
        kind: ArtifactKind::Directory,
        source: ArtifactLocation::Tree(entries),
    }
}

fn select(source: Artifact, path: &str, kind: ArtifactKind) -> BakeryResult<Artifact> {
    let path = Path::new(path);
    if path
        .components()
        .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        bail!("filesystem root must be a relative path without '..'");
    }
    Ok(Artifact {
        kind,
        source: ArtifactLocation::Select {
            source: Box::new(source),
            path: path.into(),
        },
    })
}

fn integer(value: u64) -> BakeryResult<ParameterValue> {
    Ok(ParameterValue::Integer(
        i64::try_from(value).whatever("rule parameter exceeds integer range")?,
    ))
}

fn shell_options(options: Option<&[Str]>) -> BakeryResult<ParameterValue> {
    Ok(ParameterValue::String(
        shlex::try_join(
            options
                .unwrap_or_default()
                .iter()
                .map(|value| value.as_str()),
        )
        .whatever("formatter arguments contain NUL")?
        .into(),
    ))
}

fn validate_root(root: &str) -> BakeryResult<()> {
    if root.is_empty()
        || Path::new(root)
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        bail!("filesystem root must be a nonempty relative path without '..'");
    }
    Ok(())
}

fn grub_source(config: &SystemConfig) -> GrubSource {
    config
        .options
        .as_ref()
        .and_then(|options| options.grub_source)
        .unwrap_or(GrubSource::Bakery)
}

fn target_name(target: &Target) -> &'static str {
    match target {
        Target::RpiTryboot => "rpi-tryboot",
        Target::RpiUboot => "rpi-uboot",
        Target::GenericGrubEfi => "generic-grub-efi",
        Target::Bsp => "bsp",
        Target::Unknown => "unknown",
    }
}
