//! Functionality for baking layers and images.

use crate::build::{Artifact, ExecutionContext, Executor, Planner};
use sidex::types::Str;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;
use reportify::{bail, whatever, ResultExt};
use rugix_bundle::manifest::{self, BundleManifest, ChunkerAlgorithm};
use rugix_disk::img_extract::extract_image_partitions;
use system::ReleaseInfo;
use tempfile::tempdir;
use tracing::info;
use url::Url;
use xscript::{run, Run};

use crate::config::recipes::ParameterValue;
use crate::config::systems::{Architecture, SystemConfig, Target};
use crate::project::library::{Library, MixinIdx};
use crate::project::ProjectRef;
use crate::utils::caching::{download, Hasher};
use crate::BakeryResult;

mod build;
pub mod customize;
pub(crate) mod pipeline;
mod recipe_order;
pub mod system;
pub mod targets;

pub(crate) mod archive;

/// Parameter overrides loaded from parameter files.
///
/// Maps recipe references, resolved from the project repository, to their parameter
/// key-value pairs. For example, `core/ssh` selects the core recipe and `ssh` selects
/// a project recipe.
pub type ParameterOverrides = HashMap<String, HashMap<String, ParameterValue>>;

/// Build-time mixin selection.
#[derive(Clone, Debug, Default)]
pub struct MixinSelection {
    /// Mixins to enable for this bake in addition to system defaults.
    pub enable: Vec<String>,
    /// Mixins to disable for this bake.
    pub disable: Vec<String>,
    /// Do not enable mixins configured on the system by default.
    pub no_default_mixins: bool,
}

/// Load and merge parameter overrides from the given parameter files.
///
/// Later files take precedence over earlier ones.
pub fn load_parameter_overrides(param_files: &[PathBuf]) -> BakeryResult<ParameterOverrides> {
    let mut overrides = ParameterOverrides::new();
    for path in param_files {
        let contents = fs::read_to_string(path)
            .whatever_with(|_| format!("unable to read parameter file {path:?}"))?;
        let file_overrides: ParameterOverrides = toml::from_str(&contents)
            .whatever_with(|_| format!("unable to parse parameter file {path:?}"))?;
        for (recipe, params) in file_overrides {
            overrides.entry(recipe).or_default().extend(params);
        }
    }
    Ok(overrides)
}

pub fn bake_system(
    project: &ProjectRef,
    release_info: &ReleaseInfo,
    system: &str,
    output: &Path,
    source_date_epoch: Option<u64>,
    param_overrides: &ParameterOverrides,
    mixin_selection: &MixinSelection,
    bundle_options: Option<&BundleOpts>,
    selection: &ArtifactSelection,
) -> BakeryResult<()> {
    let context = ExecutionContext::resolve(source_date_epoch)?;
    let system_config = project
        .config()
        .get_system_config(system)
        .ok_or_else(|| whatever!("unable to find system {system}"))?;
    let standard = system_config.target.is_some() || system_config.image.is_some();
    let configured = system_config.bundle.as_ref();
    if !standard
        && (system_config.options.is_some()
            || configured.is_some_and(|bundle| {
                bundle.enabled.is_some() || bundle.compression.is_some() || bundle.chunker.is_some()
            }))
    {
        bail!("options and bundle encoding settings require target or image");
    }
    if system_config
        .options
        .as_ref()
        .is_some_and(|options| options.grub_source.is_some())
        && !matches!(system_config.target, Some(Target::GenericGrubEfi))
    {
        bail!("options.grub-source requires target = \"generic-grub-efi\"");
    }
    if !standard
        && bundle_options.is_some_and(|opts| opts.disable_compression || opts.chunker.is_some())
    {
        bail!("--disable-compression and --chunker require a system with target or image; configure the bundle in the system's rules instead");
    }
    let mut resolved = BundleOpts {
        disable_compression: configured.and_then(|b| b.compression) == Some(false),
        chunker: configured.and_then(|bundle| bundle.chunker.clone()),
        bundle_version: release_info.system_version.clone(),
        products: configured
            .and_then(|bundle| bundle.products.as_ref())
            .map(|products| products.iter().map(|product| product.to_string()).collect())
            .unwrap_or_default(),
    };
    if let Some(overrides) = bundle_options {
        resolved.disable_compression |= overrides.disable_compression;
        if overrides.chunker.is_some() {
            resolved.chunker = overrides.chunker.clone();
        }
    }
    let supports_bundle = matches!(
        system_config.target,
        Some(Target::GenericGrubEfi | Target::RpiTryboot | Target::RpiUboot | Target::Bsp)
    );
    let bundle_enabled = configured
        .and_then(|bundle| bundle.enabled)
        .unwrap_or(supports_bundle);
    if bundle_enabled && !supports_bundle {
        bail!("bundle.enabled = true requires a target that supports bundles (generic-grub-efi, rpi-tryboot, rpi-uboot, or bsp)");
    }
    if !bundle_enabled
        && release_info.system_version.is_some()
        && system_config
            .rules
            .as_ref()
            .is_none_or(|rules| rules.is_empty())
    {
        bail!("--system-version requires an enabled predefined bundle or custom system rules");
    }
    let bundle_options = bundle_enabled.then_some(&resolved);
    info!("baking system `{system}`");
    let layer_bakery = LayerBakery::new(project, system_config.architecture, param_overrides);
    let mut planner = Planner::new(project.repositories()?)?.with_layers(project, param_overrides);
    let baked_layer =
        layer_bakery.plan_system_layer(&mut planner, system_config, mixin_selection)?;
    build::assemble(
        project,
        planner,
        baked_layer,
        system_config,
        bundle_options,
        release_info,
        system,
        output,
        context,
        selection,
    )
}

pub struct LayerBakery<'p> {
    project: &'p ProjectRef,
    arch: Architecture,
    param_overrides: &'p ParameterOverrides,
}

impl<'p> LayerBakery<'p> {
    pub fn new(
        project: &'p ProjectRef,
        arch: Architecture,
        param_overrides: &'p ParameterOverrides,
    ) -> Self {
        Self {
            project,
            arch,
            param_overrides,
        }
    }

    fn plan_system_layer(
        &self,
        planner: &mut Planner,
        system_config: &SystemConfig,
        mixin_selection: &MixinSelection,
    ) -> BakeryResult<BTreeMap<Str, Artifact>> {
        let repository = self.project.repositories()?.root_repository;
        let mut outputs = planner.layer(
            repository,
            &system_config.layer,
            self.arch,
            BTreeMap::new(),
            BTreeMap::new(),
        )?;
        for mixin in self.resolve_mixins(system_config, mixin_selection)? {
            outputs = planner.mixin(mixin, self.arch, outputs)?;
        }
        Ok(outputs)
    }

    pub fn bake_root(&self, layer: &str, source_date_epoch: Option<u64>) -> BakeryResult<PathBuf> {
        let context = ExecutionContext::resolve(source_date_epoch)?;
        let repository = self.project.repositories()?.root_repository;
        let mut planner = Planner::new(self.project.repositories()?)?
            .with_layers(self.project, self.param_overrides);
        let outputs = planner.layer(
            repository,
            layer,
            self.arch,
            BTreeMap::new(),
            BTreeMap::new(),
        )?;
        let plan = planner.finish(BTreeMap::from([(
            "archive".into(),
            outputs["archive"].clone(),
        )]));
        let mut executor = Executor::for_project(self.project, context)?;
        let archive = executor.execute(&plan)?["archive"].clone();
        executor.keep_artifact(&archive);
        Ok(archive)
    }

    fn resolve_mixins(
        &self,
        system_config: &SystemConfig,
        selection: &MixinSelection,
    ) -> BakeryResult<Vec<MixinIdx>> {
        let library = self.project.library()?;
        let root_repo = library.repositories.root_repository;
        let disabled = selection
            .disable
            .iter()
            .map(|name| {
                library
                    .lookup_mixin(root_repo, name)
                    .ok_or_else(|| whatever!("unable to find mixin `{name}`"))
            })
            .collect::<BakeryResult<HashSet<_>>>()?;

        let mut requested = Vec::new();
        if !selection.no_default_mixins {
            for name in system_config.mixins.as_deref().unwrap_or_default() {
                let idx = library
                    .lookup_mixin(root_repo, name)
                    .ok_or_else(|| whatever!("unable to find mixin `{name}`"))?;
                if !disabled.contains(&idx) {
                    requested.push(idx);
                }
            }
        }
        for name in &selection.enable {
            let idx = library
                .lookup_mixin(root_repo, name)
                .ok_or_else(|| whatever!("unable to find mixin `{name}`"))?;
            if disabled.contains(&idx) {
                bail!("mixin `{name}` is both enabled and disabled");
            }
            requested.push(idx);
        }

        let mut resolved = Vec::new();
        let mut state = HashMap::new();
        for mixin in requested {
            self.resolve_mixin(mixin, &disabled, &mut state, &mut resolved)?;
        }
        Ok(resolved)
    }

    fn resolve_mixin(
        &self,
        mixin: MixinIdx,
        disabled: &HashSet<MixinIdx>,
        state: &mut HashMap<MixinIdx, VisitState>,
        resolved: &mut Vec<MixinIdx>,
    ) -> BakeryResult<()> {
        match state.get(&mixin) {
            Some(VisitState::Done) => return Ok(()),
            Some(VisitState::Visiting) => bail!("cycle while resolving mixins"),
            None => {}
        }
        if disabled.contains(&mixin) {
            let library = self.project.library()?;
            bail!("mixin `{}` is disabled", library.mixins[mixin].name);
        }
        state.insert(mixin, VisitState::Visiting);
        let dependencies = {
            let library = self.project.library()?;
            let mixin_ref = &library.mixins[mixin];
            let mixin_config = mixin_ref.config(self.arch).ok_or_else(|| {
                whatever!("no mixin configuration for architecture `{}`", self.arch)
            })?;
            mixin_config
                .dependencies
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|dependency| {
                    let dependency_idx = library
                        .lookup_mixin(mixin_ref.repo, dependency)
                        .ok_or_else(|| whatever!("unable to find mixin `{dependency}`"))?;
                    if disabled.contains(&dependency_idx) {
                        bail!(
                            "mixin `{dependency}` is disabled but required by `{}`",
                            mixin_ref.name
                        );
                    }
                    Ok(dependency_idx)
                })
                .collect::<BakeryResult<Vec<_>>>()?
        };
        for dependency_idx in dependencies {
            self.resolve_mixin(dependency_idx, disabled, state, resolved)?;
        }
        state.insert(mixin, VisitState::Done);
        resolved.push(mixin);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VisitState {
    Visiting,
    Done,
}

pub(crate) fn push_parameter_overrides(
    layer_id: &mut Hasher,
    param_overrides: &ParameterOverrides,
    library: &Library,
) {
    if param_overrides.is_empty() {
        return;
    }
    // Invalidate layers built when overrides were matched by bare recipe name.
    layer_id.push("parameter-override-resolution", "project-repository");
    let mut sorted_overrides: Vec<_> = param_overrides.iter().collect();
    sorted_overrides.sort_by_key(|(k, _)| k.as_str());
    for (recipe, params) in &sorted_overrides {
        if let Some(idx) = library.lookup(library.repositories.root_repository, recipe) {
            let repository = library.recipes[idx].repository;
            layer_id.push(
                &format!("override-repository:{recipe}"),
                library.repositories[repository].source.id.as_str(),
            );
        }
        let mut sorted_params: Vec<_> = params.iter().collect();
        sorted_params.sort_by_key(|(k, _)| k.as_str());
        for (param, value) in &sorted_params {
            layer_id.push(&format!("override:{recipe}:{param}"), value.to_string());
        }
    }
}

pub(crate) fn extract(
    project: &ProjectRef,
    image_url: &str,
    layer_path: &Path,
    source_date_epoch: u64,
) -> BakeryResult<()> {
    let image_url = image_url
        .parse::<Url>()
        .whatever("unable to parse image URL")?;
    let local = image_url.scheme() == "file";
    let source = project.dir().join(image_url.path().trim_start_matches('/'));
    let locked_image;
    let mut image_path = if let Some(session) = &project.inputs {
        locked_image = tempdir().whatever("unable to stage imported layer")?;
        let filename = image_url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .filter(|s| !s.is_empty())
            .unwrap_or("image");
        let path = locked_image.path().join(filename);
        if local {
            let entry = session.store.resolve(
                "layer",
                crate::config::inputs::InputKind::File,
                image_url.as_str(),
                |_, file| {
                    fs::copy(&source, file).whatever("unable to retain base layer")?;
                    Ok(None)
                },
            )?;
            fs::copy(session.store.file(&entry)?, &path).whatever("unable to stage base layer")?;
        } else {
            session.store.fetch("layer", image_url.as_str(), &path)?;
        }
        path
    } else if local {
        source
    } else {
        download(&image_url)?
    };
    if image_path.extension() == Some("xz".as_ref()) {
        let decompressed_image_path = image_path.with_extension("");
        if !decompressed_image_path.is_file() {
            info!("decompressing XZ image");
            run!(["xz", "-d", "-k", image_path]).whatever("unable to decompress image")?;
        }
        image_path = decompressed_image_path;
    }
    if image_path.extension() == Some("gz".as_ref()) {
        let decompressed_image_path = image_path.with_extension("");
        if !decompressed_image_path.is_file() {
            info!("decompressing GZ image");
            run!(["gzip", "-d", "-k", image_path]).whatever("unable to decompress image")?;
        }
        image_path = decompressed_image_path;
    }
    if let Some(parent) = layer_path.parent() {
        if !parent.exists() {
            fs::create_dir_all(parent).whatever("unable to create layer path")?;
        }
    }
    let temp_dir = tempdir().whatever("unable to create temporary directory")?;
    let temp_dir_path = temp_dir.path();
    let system_dir = temp_dir_path.join("roots/system");
    let boot_dir = temp_dir_path.join("roots/boot");
    std::fs::create_dir_all(&system_dir).whatever("unable to create system directory")?;
    std::fs::create_dir_all(&boot_dir).whatever("unable to create boot directory")?;
    if image_path.extension() == Some("tar".as_ref()) {
        info!("Copying root filesystem {image_path:?}");
        archive::extract(&image_path, &system_dir)
            .whatever("failed to extract root file system")?;
    } else {
        info!("extracting partitions from disk image");
        extract_image_partitions(
            &image_path,
            &[(1, boot_dir.as_path()), (2, system_dir.as_path())],
            temp_dir_path,
        )
        .whatever("unable to extract partitions from disk image")?;
    }
    archive::create(temp_dir_path, layer_path, Some(source_date_epoch as i64))
        .whatever("failed to create layer tar file")
}

/// Bundle options.
#[derive(Args, Clone, Debug)]
pub struct BundleOpts {
    /// Disable compression of the bundle.
    #[clap(long)]
    disable_compression: bool,
    /// Use a specific chunking algorithm.
    #[clap(long)]
    chunker: Option<ChunkerAlgorithm>,
    /// Version of the system, recorded in the bundle for rollback protection.
    #[clap(skip)]
    bundle_version: Option<String>,
    /// Products of the bundle, from the system's configuration.
    #[clap(skip)]
    products: Vec<String>,
}

impl BundleOpts {
    /// Override the configured bundle compression when requested.
    pub fn overrides(disable_compression: bool) -> Option<Self> {
        disable_compression.then(|| Self {
            disable_compression,
            chunker: None,
            bundle_version: None,
            products: Vec::new(),
        })
    }

    /// Record the version and products in a bundle manifest.
    fn identify(&self, manifest: BundleManifest) -> BundleManifest {
        let products = (!self.products.is_empty()).then(|| {
            self.products
                .iter()
                .map(|product| product.as_str().into())
                .collect()
        });
        manifest
            .with_version(self.bundle_version.as_deref().map(Into::into))
            .with_products(products)
    }

    pub fn chunker_algorithm(&self) -> ChunkerAlgorithm {
        self.chunker.clone().unwrap_or(ChunkerAlgorithm::Casync {
            avg_block_size_kib: 64,
        })
    }
}

pub fn bake_bundle(
    system_path: &Path,
    output: &Path,
) -> BakeryResult<si_crypto_hashes::HashDigest> {
    let source = system_path.join("system.rugixb");
    if !source.is_file() {
        bail!("system assembly did not export a bundle artifact");
    }
    crate::build::copy_file(&source, output)?;
    rugix_bundle::bundle_hash(output).whatever("unable to hash assembled update bundle")
}

/// Standard boot and system payloads differ only in the system partition number.
fn standard_bundle_config(opts: &BundleOpts, system_partition: u32) -> BundleManifest {
    let compression = if opts.disable_compression {
        None
    } else {
        Some(manifest::Compression::Xz(manifest::XzCompression::new()))
    };
    let payloads = [("boot", 2), ("system", system_partition)]
        .into_iter()
        .map(|(slot, partition)| {
            manifest::Payload::new(
                manifest::DeliveryConfig::Slot(manifest::SlotDeliveryConfig { slot: slot.into() }),
                format!("partition-{partition}.img"),
            )
            .with_block_encoding(Some(
                manifest::BlockEncoding::new(opts.chunker_algorithm())
                    .with_deduplicate(Some(true))
                    .with_compression(compression.clone()),
            ))
        })
        .collect::<Vec<_>>();
    opts.identify(manifest::BundleManifest::new(
        manifest::UpdateType::Full,
        payloads.into(),
    ))
}

fn bsp_bundle_config(system_path: &Path, opts: &BundleOpts) -> BakeryResult<BundleManifest> {
    use crate::config::bsp::BspConfig;

    let bsp_toml_path = system_path.join("bsp/rugix-bsp.toml");
    let content = fs::read_to_string(&bsp_toml_path)
        .whatever("unable to read rugix-bsp.toml for bundle config")?;
    let bsp: BspConfig = toml::from_str(&content).whatever("unable to parse rugix-bsp.toml")?;

    let bundle = bsp.bundle.as_ref();
    let payloads_list = bundle.map(|b| &b.payloads).filter(|p| !p.is_empty());
    let Some(payloads_list) = payloads_list else {
        bail!("rugix-bsp.toml has no [[bundle.payloads]] entries; set [systems.<name>.bundle] enabled = false to disable bundles");
    };

    let compression = if opts.disable_compression {
        None
    } else {
        Some(manifest::Compression::Xz(manifest::XzCompression::new()))
    };

    let payloads = payloads_list
        .iter()
        .map(|p| {
            let filename = if let Some(partition) = p.partition {
                format!("partition-{partition}.img")
            } else if let Some(file) = &p.file {
                file.to_string()
            } else {
                return Err(whatever!(
                    "bundle payload for slot {:?} must have either partition or file",
                    p.slot
                ));
            };
            Ok(manifest::Payload::new(
                manifest::DeliveryConfig::Slot(manifest::SlotDeliveryConfig {
                    slot: p.slot.clone(),
                }),
                filename,
            )
            .with_block_encoding(Some(
                manifest::BlockEncoding::new(opts.chunker_algorithm())
                    .with_deduplicate(Some(true))
                    .with_compression(compression.clone()),
            )))
        })
        .collect::<BakeryResult<_>>()?;

    Ok(opts.identify(manifest::BundleManifest::new(
        manifest::UpdateType::Full,
        payloads,
    )))
}

/// Published artifacts needed by a command.
pub enum ArtifactSelection {
    All,
    Exclude(Vec<String>),
    Names(Vec<String>),
}

impl ArtifactSelection {
    pub fn select(&self, outputs: &mut BTreeMap<Str, Artifact>) -> BakeryResult<()> {
        match self {
            Self::All => {}
            Self::Exclude(names) => {
                outputs.retain(|name, _| !names.iter().any(|excluded| excluded == name.as_str()))
            }
            Self::Names(names) => {
                for name in names {
                    if !outputs.contains_key(name.as_str()) {
                        bail!(
                            "unknown system artifact {name:?}; available artifacts: {}",
                            outputs
                                .keys()
                                .map(|name| name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                }
                outputs.retain(|name, _| {
                    name == "build-context.json"
                        || names.iter().any(|requested| requested == name.as_str())
                });
            }
        }
        Ok(())
    }
}
