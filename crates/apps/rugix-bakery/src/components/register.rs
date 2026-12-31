//! Resolve paths while the contributing rule or recipe is still running.

use std::path::{Path, PathBuf};
use std::{env, fs};

use reportify::{bail, whatever, ResultExt};
use sidex::types::{Seq, Str};

use crate::config::components::{Component, Distribution, Entry};
use crate::{inputs, BakeryResult};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Register a component with flags or a JSON component definition.
    Add(Box<Add>),
}

#[derive(clap::Args)]
pub struct Add {
    #[arg(required_unless_present = "from")]
    name: Option<String>,
    #[arg(long, required_unless_present = "from")]
    version: Option<String>,
    #[arg(long, exclusive = true)]
    from: Option<PathBuf>,
    #[arg(long)]
    architecture: Option<String>,
    #[arg(long)]
    supplier: Option<String>,
    #[arg(long)]
    homepage: Option<String>,
    #[arg(long)]
    purl: Option<String>,
    #[arg(long)]
    license: Option<String>,
    #[arg(long)]
    notice: Vec<String>,
    #[arg(long)]
    file: Vec<String>,
    #[arg(long)]
    dependency: Vec<String>,
    #[arg(long)]
    package: Option<String>,
    #[arg(long)]
    source_url: Option<String>,
    #[arg(long)]
    source_sha256: Option<String>,
    #[arg(long)]
    source_input: Option<String>,
    #[arg(long)]
    source: Vec<String>,
    #[arg(long)]
    sbom: Option<String>,
    #[arg(long, conflicts_with = "bundle_only")]
    image_only: bool,
    #[arg(long)]
    bundle_only: bool,
}

fn list(items: Vec<String>) -> Option<Seq<Str>> {
    (!items.is_empty()).then(|| items.into_iter().map(Str::from).collect())
}

impl Command {
    pub fn run(self) -> BakeryResult<()> {
        let Self::Add(args) = self;
        let origin = env::var("RUGIX_COMPONENT_ORIGIN").whatever("expected a recipe or rule")?;
        let dir = match env::var_os("RUGIX_COMPONENT_DIR") {
            Some(path) => PathBuf::from(path),
            None => PathBuf::from(env::var("RUGIX_LAYER_DIR").whatever("missing layer directory")?)
                .join("evidence/components"),
        };
        if let Some(path) = args.from {
            return save(
                crate::config::load_json(&path)?,
                path.parent(),
                &dir,
                &origin,
            );
        }
        let mut component = Component::new(
            args.name.expect("required name"),
            args.version.expect("required version"),
        );
        component.architecture = args.architecture.map(Into::into);
        component.supplier = args.supplier.map(Into::into);
        component.homepage = args.homepage.map(Into::into);
        component.purl = args.purl.map(Into::into);
        component.license = args.license.map(Into::into);
        component.notices = list(args.notice);
        component.files = list(args.file);
        component.dependencies = list(args.dependency);
        component.package = args.package.map(Into::into);
        component.source_url = args.source_url.map(Into::into);
        component.source_sha256 = args.source_sha256.map(Into::into);
        component.source_input = args.source_input.map(Into::into);
        component.sources = list(args.source);
        component.sbom = args.sbom.map(Into::into);
        if args.image_only {
            component.distribution = Some(Distribution::Image);
        } else if args.bundle_only {
            component.distribution = Some(Distribution::Bundle);
        }
        save(component, None, &dir, &origin)
    }
}

fn local(base: Option<&Path>, name: &str) -> BakeryResult<PathBuf> {
    let Some(base) = base else {
        return Ok(name.into());
    };
    let path = base
        .join(name)
        .canonicalize()
        .whatever_with(|_| format!("missing component file {name:?}"))?;
    let root = base
        .join(".")
        .canonicalize()
        .whatever("invalid definition directory")?;
    if Path::new(name).is_absolute() || !path.starts_with(root) {
        bail!("component file outside definition directory: {name:?}");
    }
    Ok(path)
}

pub fn save(
    mut component: Component,
    base: Option<&Path>,
    dir: &Path,
    origin: &str,
) -> BakeryResult<()> {
    super::validate(&component)?;
    let mut notices: Vec<_> = component.notice.take().into_iter().collect();
    for file in component.notices.take().into_iter().flatten() {
        notices.push(
            fs::read_to_string(local(base, &file)?)
                .whatever("unable to read component notice")?
                .into(),
        );
    }
    if !notices.is_empty() {
        component.notice = Some(notices.join("\n\n").into());
    }
    let mut entry = Entry::new(component, origin, Default::default(), Default::default());
    for name in entry.component.sources.take().into_iter().flatten() {
        let path = local(base, &name)?;
        let file = Path::new(name.as_str())
            .file_name()
            .map(|n| n.to_str().expect("UTF-8 component file name"))
            .ok_or_else(|| whatever!("invalid source name"))?;
        attach(&mut entry, dir, file, &path)?;
    }
    if let Some(name) = &entry.component.source_input {
        let (store, scope) = inputs::helper::input_store()?;
        let path = store.used_file(&format!("{scope}/{name}"))?;
        let name = name.clone();
        attach(&mut entry, dir, &name, &path)?;
    }
    if let Some(name) = entry.component.sbom.take() {
        let path = local(base, &name)?;
        let children = super::import::read(&path)?;
        for mut child in children {
            child.distribution = entry.component.distribution;
            entry
                .component
                .dependencies
                .get_or_insert_default()
                .push(super::reference(&child).into());
            let mut embedded = Entry::new(
                child,
                format!("sbom:{origin}/{}", entry.component.name),
                Default::default(),
                Default::default(),
            );
            embedded
                .source_ids
                .push(super::declared_id(&entry.component));
            super::store(dir, &embedded)?;
        }
    }
    super::store(dir, &entry)
}

fn attach(entry: &mut Entry, dir: &Path, name: &str, path: &Path) -> BakeryResult<()> {
    super::check_name(name)?;
    let digest = inputs::hash(path)?;
    if entry
        .materials
        .insert(name.into(), digest.as_str().into())
        .is_some()
    {
        bail!("duplicate source file {name:?}");
    }
    let files = dir.join("files");
    fs::create_dir_all(&files).whatever("unable to create component sources directory")?;
    fs::copy(path, files.join(digest)).whatever("unable to save component source")?;
    Ok(())
}
