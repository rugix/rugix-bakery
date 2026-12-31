//! Applies a set of recipes to a system.

use sidex::types::{Map, Str};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use reportify::{bail, ResultExt};
use rugix_cli::{cli_msg, StatusSegmentRef};
use rugix_fs::mount::{MountStack, Mounted};
use tempfile::tempdir;
use tracing::info;
use xscript::{cmd, vars, Cmd, Run};

use crate::cli::status::CliLog;
use crate::config::layers::LayerConfig;
use crate::config::mixins::MixinConfig;
use crate::config::recipes::ParameterValue;
use crate::config::systems::Architecture;
use crate::oven::{archive, recipe_order};
use crate::project::library::Library;
use crate::project::recipes::{PackageManager, Recipe, StepKind};
use crate::project::repositories::RepositoryIdx;
use crate::project::ProjectRef;
use crate::BakeryResult;

/// Private recipe workspace and dependency registration path.
struct LayerContext {
    build_dir: PathBuf,
    registrations: PathBuf,
}

struct Logger {
    cli_log: StatusSegmentRef<CliLog>,
    state: Mutex<LoggerState>,
}

struct LoggerState {
    log_file: fs::File,
    line_buffer: Vec<u8>,
}

impl Logger {
    pub fn new(layer_name: &str, layer_path: &Path) -> BakeryResult<Self> {
        let log_file = fs::File::create(layer_path.join("build.log"))
            .whatever("error creating layer log file")?;
        Ok(Self {
            cli_log: rugix_cli::add_status(CliLog::new(format!("Layer: {layer_name}"))),
            state: Mutex::new(LoggerState {
                log_file,
                line_buffer: Vec::new(),
            }),
        })
    }

    pub fn current_lines(&self) -> String {
        let mut state = self.state.lock().unwrap();
        self.flush_line(&mut state);
        self.cli_log.current_lines()
    }

    pub fn write(&self, bytes: &[u8]) {
        let mut state = self.state.lock().unwrap();
        let _ = state.log_file.write_all(&bytes);
        for b in bytes {
            if *b == b'\n' {
                self.flush_line(&mut state);
            } else {
                state.line_buffer.push(*b);
            }
        }
    }

    fn flush_line(&self, state: &mut LoggerState) {
        self.cli_log
            .push_line(String::from_utf8_lossy(&state.line_buffer).into_owned());
        state.line_buffer.clear();
    }
}

/// Apply a planned recipe schedule with resolved, read-only artifact inputs.
pub(crate) fn customize(
    project: &ProjectRef,
    arch: Architecture,
    name: &str,
    jobs: &[RecipeJob],
    inputs: &BTreeMap<Str, PathBuf>,
    src: Option<&Path>,
    target: &Path,
    registrations: &Path,
    source_date_epoch: u64,
) -> BakeryResult<()> {
    let bundle_dir = tempdir().whatever("unable to create temporary directory")?;
    let bundle_dir = bundle_dir.path();
    if let Some(src) = src {
        info!("Extracting layer.");
        archive::extract(src, bundle_dir).whatever("failed to extract layer")?;
    } else {
        info!("Creating empty layer.");
        std::fs::create_dir_all(&bundle_dir).whatever("unable ot create layer directory")?;
    }
    let layer_ctx = LayerContext {
        build_dir: bundle_dir.to_path_buf(),
        registrations: registrations.to_path_buf(),
    };
    let root_dir = bundle_dir.join("roots/system");
    std::fs::create_dir_all(&root_dir).ok();
    let output_dir = target.parent().expect("layer archive has a parent");
    let logger = Logger::new(name, output_dir)?;
    if let Err(error) = apply_recipes(
        &layer_ctx,
        &logger,
        project,
        arch,
        jobs,
        inputs,
        &root_dir,
        source_date_epoch,
    ) {
        let last_lines = logger.current_lines();

        cli_msg!("Log: {:?}", output_dir.join("build.log"));
        for line in last_lines.lines() {
            cli_msg!("> {line}")
        }

        return Err(error);
    }

    // Clean up /run and /tmp directories - we can't mount tmpfs in a user namespace,
    // so we remove and recreate them to ensure they're empty in the final image.
    for dir_name in ["run", "tmp"] {
        let dir_path = root_dir.join(dir_name);
        if dir_path.exists() {
            // Preserve the original permissions
            let permissions = fs::metadata(&dir_path)
                .whatever_with(|_| format!("unable to read permissions of /{dir_name}"))?
                .permissions();
            fs::remove_dir_all(&dir_path)
                .whatever_with(|_| format!("unable to remove /{dir_name}"))?;
            fs::create_dir_all(&dir_path)
                .whatever_with(|_| format!("unable to create /{dir_name}"))?;
            fs::set_permissions(&dir_path, permissions)
                .whatever_with(|_| format!("unable to set permissions of /{dir_name}"))?;
        }
    }

    if project.inputs.is_some() && root_dir.join("sbin/apk").exists() {
        tracing::warn!(
            "APK downloads are not recorded. Use rugix-build to retain packages for offline builds."
        );
    }
    info!("packing system files");
    archive::create(bundle_dir, target, Some(source_date_epoch as i64))
        .whatever("failed to package system files")?;
    Ok(())
}

#[derive(Debug)]
pub(crate) struct RecipeJob {
    pub recipe: Arc<Recipe>,
    pub parameters: HashMap<String, ParameterValue>,
}

#[derive(Clone, Copy)]
pub(crate) struct RecipeFragment<'a> {
    recipes: Option<&'a [Str]>,
    exclude: Option<&'a [Str]>,
    parameters: Option<&'a Map<Str, Map<Str, ParameterValue>>>,
}

impl<'a> RecipeFragment<'a> {
    pub(crate) fn from_layer(config: &'a LayerConfig) -> Self {
        Self {
            recipes: config.recipes.as_deref(),
            exclude: config.exclude.as_deref(),
            parameters: config.parameters.as_ref(),
        }
    }

    pub(crate) fn from_mixin(config: &'a MixinConfig) -> Self {
        Self {
            recipes: config.recipes.as_deref(),
            exclude: config.exclude.as_deref(),
            parameters: config.parameters.as_ref(),
        }
    }
}

pub(crate) fn recipe_schedule(
    repo: RepositoryIdx,
    fragment: RecipeFragment<'_>,
    library: &Library,
    param_overrides: &super::ParameterOverrides,
) -> BakeryResult<Vec<RecipeJob>> {
    let mut stack = fragment
        .recipes
        .unwrap_or_default()
        .iter()
        .map(|name| library.try_lookup(repo, name))
        .collect::<BakeryResult<Vec<_>>>()?;
    let mut enabled = stack.iter().cloned().collect::<HashSet<_>>();
    while let Some(idx) = stack.pop() {
        let recipe = &library.recipes[idx];
        for name in recipe.config.dependencies.as_deref().unwrap_or_default() {
            let dependency = library.try_lookup(recipe.repository, name)?;
            if enabled.insert(dependency) {
                stack.push(dependency);
            }
        }
    }
    for excluded in fragment.exclude.unwrap_or_default() {
        let excluded = library.try_lookup(repo, excluded.deref())?;
        enabled.remove(&excluded);
    }
    let parameters = fragment
        .parameters
        .map(|parameters| {
            parameters
                .iter()
                .map(|(name, parameters)| {
                    let recipe = library.try_lookup(repo, name.deref())?;
                    if !enabled.contains(&recipe) {
                        bail!("recipe with name {name} is not part of the layer");
                    }
                    Ok((recipe, parameters))
                })
                .collect::<BakeryResult<HashMap<_, _>>>()
        })
        .transpose()?
        .unwrap_or_default();
    // Parameter files belong to the project, even when the fragment comes from a
    // dependency.
    let mut overrides = HashMap::new();
    for (name, params) in param_overrides {
        let Some(recipe) = library.lookup(library.repositories.root_repository, name) else {
            continue;
        };
        if overrides.insert(recipe, params).is_some() {
            bail!("multiple parameter override names resolve to recipe `{name}`");
        }
    }
    recipe_order::order_recipes(library, enabled)?
        .into_iter()
        .map(|idx| {
            let recipe = library.recipes[idx].clone();
            let recipe_params = parameters.get(&idx);
            if let Some(params) = recipe_params {
                for param_name in params.keys() {
                    if !recipe
                        .config
                        .parameters
                        .as_ref()
                        .map(|parameters| parameters.contains_key(param_name))
                        .unwrap_or_default()
                    {
                        bail!(
                            "unknown parameter `{param_name}` of recipe `{}`",
                            recipe.name
                        );
                    }
                }
            }
            let override_params = overrides.get(&idx);
            let mut parameters = HashMap::new();
            if let Some(p) = &recipe.config.parameters {
                for (name, def) in p {
                    if let Some(value) = override_params.and_then(|p| p.get(name.as_str())) {
                        parameters.insert(name.to_string(), value.clone());
                        continue;
                    }
                    if let Some(params) = recipe_params {
                        if let Some(value) = params.get(name) {
                            parameters.insert(name.to_string(), value.clone());
                            continue;
                        }
                    }
                    if let Some(default) = &def.default {
                        parameters.insert(name.to_string(), default.clone());
                        continue;
                    }
                    bail!("unable to find value for parameter `{name}`");
                }
            }
            Ok(RecipeJob { recipe, parameters })
        })
        .collect()
}

fn run_cmd(logger: &Logger, cmd: Cmd<OsString>) -> BakeryResult<()> {
    let mut command = Command::new(cmd.prog());
    command.args(cmd.args());
    if let Some(vars) = cmd.vars() {
        if vars.is_clean() {
            command.env_clear();
        }
        for (name, value) in vars.values() {
            if let Some(value) = value {
                command.env(name, value);
            } else {
                command.env_remove(name);
            }
        }
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .whatever_with(|_| format!("unable to spawn command {cmd}"))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    fn copy_log<R: Read>(logger: &Logger, mut reader: R) {
        let mut buffer = vec![0; 8192];
        while let Ok(read) = reader.read(&mut buffer) {
            if read == 0 {
                break;
            }
            logger.write(&buffer[..read]);
        }
    }

    let status = std::thread::scope(|scope| {
        scope.spawn(|| copy_log(logger, stdout));
        scope.spawn(|| copy_log(logger, stderr));
        child.wait()
    });

    let status = status.whatever_with(|_| format!("unable to spawn command {cmd}"))?;
    if !status.success() {
        bail!("failed with exit code {}", status.code().unwrap_or(1));
    }
    Ok(())
}

fn apply_recipes(
    layer_ctx: &LayerContext,
    logger: &Logger,
    project: &ProjectRef,
    arch: Architecture,
    jobs: &[RecipeJob],
    inputs: &BTreeMap<Str, PathBuf>,
    root_dir_path: &Path,
    source_date_epoch: u64,
) -> BakeryResult<()> {
    let mut mount_stack = MountStack::new();

    fn mount_all(
        project: &ProjectRef,
        root_dir_path: &Path,
        stack: &mut MountStack,
    ) -> BakeryResult<()> {
        stack.push(
            Mounted::bind_recursive("/dev", root_dir_path.join("dev"))
                .whatever("unable to mount /dev")?,
        );
        stack.push(
            Mounted::bind_recursive("/sys", root_dir_path.join("sys"))
                .whatever("unable to mount /sys")?,
        );
        stack.push(
            Mounted::bind_recursive("/proc", root_dir_path.join("proc"))
                .whatever("unable to mount /proc")?,
        );

        if let Some(session) = &project.inputs {
            let mount = root_dir_path.join("run/rugix/bakery/inputs");
            fs::create_dir_all(&mount).whatever("unable to create input mount")?;
            stack.push(
                Mounted::bind(&session.store.0, &mount)
                    .whatever("unable to expose build inputs")?,
            );
        }
        let project_dir = root_dir_path.join("run/rugix/bakery/project");
        fs::create_dir_all(&project_dir).whatever("unable to create project directory")?;

        let resolved_resolv = root_dir_path.join("run/systemd/resolve/stub-resolv.conf");
        fs::create_dir_all(resolved_resolv.parent().unwrap())
            .whatever("unable to create `systemd/resolve` directory")?;
        let resolv_conf =
            fs::read("/etc/resolv.conf").whatever("unable to read `/etc/resolv.conf")?;
        fs::write(resolved_resolv, resolv_conf).whatever("unable to write `resolv.conf`")?;

        stack.push(
            Mounted::bind_recursive(project.dir(), &project_dir)
                .whatever("unable to bind mount project directory")?,
        );

        Ok(())
    }

    for (idx, job) in jobs.iter().enumerate() {
        let recipe = &job.recipe;
        let input_dir = tempdir().whatever("unable to create recipe input mount point")?;
        let input_source = &inputs[Str::from(idx.to_string()).as_str()];
        let _input_mount = mount_inputs(input_source, input_dir.path())?;
        info!(
            "[{:>2}/{}] {} {:?}",
            idx + 1,
            jobs.len(),
            recipe
                .config
                .description
                .as_deref()
                .unwrap_or(recipe.name.deref()),
            job.parameters
                .iter()
                .map(|(name, value)| (name, value.to_string()))
                .collect::<BTreeMap<_, _>>(),
        );

        let scope = crate::inputs::scope(project.dir(), &recipe.path, "recipe");
        crate::components::register_static(
            recipe.config.components.as_deref(),
            &recipe.path,
            &layer_ctx.build_dir.join("evidence/components"),
            &scope,
        )?;
        for step in &recipe.steps {
            info!("    - {}", step.filename);
            match &step.kind {
                StepKind::Packages { packages, manager } => {
                    if mount_stack.is_empty() {
                        mount_all(project, root_dir_path, &mut mount_stack)?;
                    }
                    let chroot_manager = if root_dir_path.join("usr/bin/apt-get").exists() {
                        PackageManager::Apt
                    } else if root_dir_path.join("sbin/apk").exists() {
                        PackageManager::Apk
                    } else {
                        bail!("unable to determine package manager")
                    };
                    let manager = manager.unwrap_or(chroot_manager);
                    if manager == chroot_manager {
                        let mut cmd = match manager {
                            PackageManager::Apt => {
                                cmd!("chroot", root_dir_path, "apt-get", "install", "-y")
                            }
                            PackageManager::Apk => {
                                cmd!("chroot", root_dir_path, "apk", "add", "--no-interactive")
                            }
                        };
                        cmd.extend_args(packages);
                        if project.inputs.is_some() {
                            cmd = cmd
                                .with_vars(vars! {APT_CONFIG="/run/rugix/bakery/inputs/apt.conf"});
                        }
                        run_cmd(
                            logger,
                            cmd.with_vars(vars! {
                                DEBIAN_FRONTEND = "noninteractive",
                                SOURCE_DATE_EPOCH = source_date_epoch.to_string(),
                                LC_ALL = "C.UTF-8",
                                LANG = "C.UTF-8",
                                LANGUAGE = "C",
                            }),
                        )
                        .whatever("unable to install packages")?;
                    }
                }
                StepKind::Install => {
                    if mount_stack.is_empty() {
                        mount_all(project, root_dir_path, &mut mount_stack)?;
                    }
                    let bakery_recipe_path = root_dir_path.join("run/rugix/bakery/recipe");
                    fs::create_dir_all(&bakery_recipe_path)
                        .whatever("unable to create recipe directory")?;
                    let _mounted_recipe = Mounted::bind(&recipe.path, &bakery_recipe_path)
                        .whatever("unable to bind mount recipe")?;
                    let chroot_layer_dir = root_dir_path.join("run/rugix/bakery/layer");
                    fs::create_dir_all(&chroot_layer_dir)
                        .whatever("unable to create layer bundle directory")?;
                    let _mounted_layer_dir = Mounted::bind(&layer_ctx.build_dir, &chroot_layer_dir)
                        .whatever("unable to bind mount layer")?;
                    let build_env_path = root_dir_path.join("run/rugix/bakery/build-env");
                    fs::create_dir_all(&build_env_path)
                        .whatever("unable to create recipe directory")?;
                    let _mounted_build_env =
                        Mounted::bind_recursive("/run/rugix/bakery", &build_env_path)
                            .whatever("unable to bind mount recipe")?;
                    let recipe_inputs = root_dir_path.join("run/rugix/bakery/recipe-inputs");
                    fs::create_dir_all(&recipe_inputs)
                        .whatever("unable to create recipe input directory")?;
                    let _recipe_inputs = mount_inputs(input_source, &recipe_inputs)?;
                    let script = format!("/run/rugix/bakery/recipe/steps/{}", step.filename);
                    let mut vars = vars! {
                        DEBIAN_FRONTEND = "noninteractive",
                        RUGIX_LAYER_DIR = "/run/rugix/bakery/layer",
                        RUGIX_ARTIFACTS_DIR = "/run/rugix/bakery/layer/artifacts",
                        RUGIX_CONTEXT_DIR = "/run/rugix/bakery/build-env/context",
                        RUGIX_CACHE_DIR = Path::new("/run/rugix/bakery/build-env/cache").join(project.local_id().as_str()),
                        RUGIX_ROOT_DIR = "/",
                        RUGIX_PROJECT_DIR = "/run/rugix/bakery/project",
                        RUGIX_ARCH = arch.as_str(),
                        RUGIX_COMPONENT_ORIGIN = &scope,
                        RUGIX_REBUILD_IF_CHANGED = Path::new("/run/rugix/bakery/project").join(&layer_ctx.registrations),
                        LAYER_REBUILD_IF_CHANGED = Path::new("/run/rugix/bakery/project").join(&layer_ctx.registrations),
                        RECIPE_INPUTS_DIR = "/run/rugix/bakery/recipe-inputs",
                        RECIPE_DIR = "/run/rugix/bakery/recipe",
                        RECIPE_STEP_PATH = &script,
                        SOURCE_DATE_EPOCH = source_date_epoch.to_string(),
                        LC_ALL = "C.UTF-8",
                        LANG = "C.UTF-8",
                        LANGUAGE = "C",
                    };
                    let helper_dir;
                    let _helper_mount;
                    if project.inputs.is_none() {
                        helper_dir = tempdir().whatever("unable to stage recipe helper")?;
                        fs::copy(
                            std::env::current_exe().whatever("unable to locate recipe helper")?,
                            helper_dir.path().join("rugix-build"),
                        )
                        .whatever("unable to copy recipe helper")?;
                        let bin = root_dir_path.join("run/rugix/bakery/bin");
                        fs::create_dir_all(&bin)
                            .whatever("unable to create recipe helper directory")?;
                        _helper_mount = Mounted::bind(helper_dir.path(), bin)
                            .whatever("unable to mount recipe helper")?;
                        vars.set("PATH","/run/rugix/bakery/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin");
                    } else {
                        vars.set("RUGIX_INPUTS", crate::inputs::MOUNT);
                        vars.set("RUGIX_INPUT_SCOPE", &scope);
                        vars.set("APT_CONFIG", "/run/rugix/bakery/inputs/apt.conf");
                        vars.set("PATH","/run/rugix/bakery/inputs/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin");
                    }
                    for (name, value) in &job.parameters {
                        vars.set(
                            format!("RECIPE_PARAM_{}", name.to_uppercase()),
                            value.to_string(),
                        );
                    }
                    run_cmd(
                        logger,
                        Cmd::new("chroot")
                            .add_arg(root_dir_path)
                            .add_arg(&script)
                            .clone()
                            .with_vars(vars),
                    )?;
                }
                StepKind::Run => {
                    let script = recipe.path.join("steps").join(&step.filename);
                    let mut vars = vars! {
                        DEBIAN_FRONTEND = "noninteractive",
                        RUGIX_LAYER_DIR = &layer_ctx.build_dir,
                        RUGIX_ARTIFACTS_DIR = layer_ctx.build_dir.join("artifacts"),
                        RUGIX_ROOT_DIR = root_dir_path,
                        RUGIX_CONTEXT_DIR = "/run/rugix/bakery/context",
                        RUGIX_CACHE_DIR = Path::new("/run/rugix/bakery/cache").join(project.local_id().as_str()),
                        RUGIX_PROJECT_DIR = project.dir(),
                        RUGIX_ARCH = arch.as_str(),
                        RUGIX_COMPONENT_ORIGIN = &scope,
                        RUGIX_REBUILD_IF_CHANGED = project.dir().join(&layer_ctx.registrations),
                        LAYER_REBUILD_IF_CHANGED = project.dir().join(&layer_ctx.registrations),
                        RECIPE_INPUTS_DIR = input_dir.path(),
                        RECIPE_DIR = &recipe.path,
                        RECIPE_STEP_PATH = &script,
                        SOURCE_DATE_EPOCH = source_date_epoch.to_string(),
                    };
                    for (name, value) in &job.parameters {
                        vars.set(
                            format!("RECIPE_PARAM_{}", name.to_uppercase()),
                            value.to_string(),
                        );
                    }
                    if let Some(session) = &project.inputs {
                        vars.set("RUGIX_INPUTS", &session.store.0);
                        vars.set("RUGIX_INPUT_SCOPE", &scope);
                    }
                    run_cmd(logger, Cmd::new(&script).with_vars(vars))?;
                }
            }
        }
    }

    Ok(())
}

/// Preserve inherited restrictions when exposing assembled recipe inputs.
fn mount_inputs(source: &Path, destination: &Path) -> BakeryResult<Mounted> {
    let mounted = Mounted::bind(source, destination).whatever("unable to mount recipe inputs")?;
    let options = crate::envs::BindMount {
        source: source.to_owned(),
        target: destination.to_owned(),
        read_only: true,
    }
    .options()?;
    xscript::run!([
        "mount",
        "-o",
        format!("remount,bind,{options}"),
        "--",
        destination
    ])
    .whatever("unable to make recipe inputs read-only")?;
    Ok(mounted)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::sync::Arc;

    use tempfile::{tempdir, TempDir};

    use crate::config::layers::LayerConfig;
    use crate::config::mixins::MixinConfig;
    use crate::config::parse_config;
    use crate::config::repositories::{PathSourceConfig, SourceConfig};
    use crate::oven::{load_parameter_overrides, push_parameter_overrides, ParameterOverrides};
    use crate::project::library::Library;
    use crate::project::repositories::{ProjectRepositories, Repository, RepositoryIdx, Source};
    use crate::utils::caching::Hasher;
    use crate::utils::idx_vec::{Idx, IdxVec};

    use super::{recipe_schedule, RecipeFragment};

    /// Qualified overrides isolate namesakes and retain precedence in imported layers and
    /// mixins.
    #[test]
    fn parameter_files_resolve_from_project_repository() {
        let (directory, library) = recipe_library();
        let first = directory.path().join("first.toml");
        fs::write(
            &first,
            r#"
["core/ssh"]
value = "first"
[ssh]
value = "project"
["extra/ssh"]
value = "extra"
["unused/ssh"]
value = "unused"
"#,
        )
        .unwrap();
        let second = directory.path().join("second.toml");
        fs::write(&second, "[\"core/ssh\"]\nvalue = \"core\"").unwrap();
        let overrides = load_parameter_overrides(&[first, second]).unwrap();
        let config = r#"
recipes = ["ssh", "core/ssh", "local/ssh"]
[parameters."core/ssh"]
value = "layer"
layer_only = "layer"
"#;
        let layer: LayerConfig = parse_config(config).unwrap();
        let mixin: MixinConfig = parse_config(config).unwrap();
        let root = library.repositories.root_repository;
        let extra = library.repositories[root].repositories["extra"];
        for fragment in [
            RecipeFragment::from_layer(&layer),
            RecipeFragment::from_mixin(&mixin),
        ] {
            let jobs = recipe_schedule(extra, fragment, &library, &overrides).unwrap();
            assert_eq!(jobs.len(), 3);
            for (name, expected) in [
                ("ssh", "project"),
                ("core/ssh", "core"),
                ("extra/ssh", "extra"),
            ] {
                let recipe = library.lookup(root, name).unwrap();
                let job = jobs
                    .iter()
                    .find(|job| Arc::ptr_eq(&job.recipe, &library.recipes[recipe]))
                    .unwrap();
                assert_eq!(job.parameters["value"].to_string(), expected);
                assert_eq!(job.parameters["untouched"].to_string(), "default");
                assert_eq!(
                    job.parameters["layer_only"].to_string(),
                    if name == "core/ssh" {
                        "layer"
                    } else {
                        "default"
                    }
                );
            }
        }
    }

    /// A bare override targets a project recipe without affecting namesakes in
    /// dependencies.
    #[test]
    fn bare_parameter_overrides_only_select_project_recipes() {
        let (_directory, library) = recipe_library();
        let overrides: ParameterOverrides = toml::from_str("[ssh]\nvalue = \"project\"").unwrap();
        let layer: LayerConfig =
            parse_config("recipes = [\"ssh\", \"core/ssh\", \"extra/ssh\"]").unwrap();
        let root = library.repositories.root_repository;
        let jobs = recipe_schedule(
            root,
            RecipeFragment::from_layer(&layer),
            &library,
            &overrides,
        )
        .unwrap();
        for job in jobs {
            assert_eq!(
                job.parameters["value"].to_string(),
                if job.recipe.repository == root {
                    "project"
                } else {
                    "default"
                }
            );
        }
    }

    /// Multiple aliases for one overridden recipe fail instead of choosing a value at
    /// random.
    #[test]
    fn parameter_override_aliases_are_rejected() {
        let (_directory, mut library) = recipe_library();
        let root = library.repositories.root_repository;
        let extra = library.repositories[root].repositories["extra"];
        Arc::get_mut(&mut library.repositories)
            .unwrap()
            .repositories[root]
            .repositories
            .insert("alias".to_owned(), extra);
        let overrides: ParameterOverrides = toml::from_str(
            "[\"extra/ssh\"]\nvalue = \"first\"\n[\"alias/ssh\"]\nvalue = \"second\"",
        )
        .unwrap();
        let layer: LayerConfig = parse_config("recipes = [\"extra/ssh\"]").unwrap();
        let error = recipe_schedule(
            root,
            RecipeFragment::from_layer(&layer),
            &library,
            &overrides,
        )
        .err()
        .unwrap();
        assert!(error
            .to_string()
            .contains("multiple parameter override names"));
    }

    /// Changing a project alias invalidates cached layers even when override text is
    /// unchanged.
    #[test]
    fn parameter_override_cache_tracks_resolved_repository() {
        let (_directory, mut library) = recipe_library();
        let overrides: ParameterOverrides =
            toml::from_str("[\"extra/ssh\"]\nvalue = \"override\"").unwrap();
        let mut original = Hasher::new();
        push_parameter_overrides(&mut original, &overrides, &library);

        let root = library.repositories.root_repository;
        let core = library.repositories.core_repository;
        Arc::get_mut(&mut library.repositories)
            .unwrap()
            .repositories[root]
            .repositories
            .insert("extra".to_owned(), core);
        let mut remapped = Hasher::new();
        push_parameter_overrides(&mut remapped, &overrides, &library);
        assert_ne!(original.finalize(), remapped.finalize());
    }

    /// Load three repositories containing recipes with the same name from temporary
    /// files.
    fn recipe_library() -> (TempDir, Library) {
        let directory = tempdir().unwrap();
        let mut repositories = IdxVec::new();
        for name in ["root", "core", "extra"] {
            let path = directory.path().join(name);
            let recipe_dir = path.join("recipes/ssh");
            fs::create_dir_all(&recipe_dir).unwrap();
            fs::write(
                recipe_dir.join("recipe.toml"),
                "[parameters]\nvalue = { default = \"default\" }\nlayer_only = { default = \"default\" }\nuntouched = { default = \"default\" }",
            )
            .unwrap();
            let source = Source::materialize(
                SourceConfig::Path(PathSourceConfig {
                    path: path.to_str().unwrap().into(),
                }),
                directory.path(),
                false,
            )
            .unwrap();
            repositories.push(Repository {
                idx: repositories.next_idx(),
                source,
                config: parse_config("").unwrap(),
                repositories: HashMap::new(),
            });
        }
        let root = RepositoryIdx::from_usize(0);
        let core = RepositoryIdx::from_usize(1);
        let extra = RepositoryIdx::from_usize(2);
        repositories[root]
            .repositories
            .insert("extra".to_owned(), extra);
        repositories[extra]
            .repositories
            .insert("local".to_owned(), root);
        let library = Library::load(Arc::new(ProjectRepositories {
            repositories,
            root_repository: root,
            core_repository: core,
        }))
        .unwrap();
        (directory, library)
    }
}
