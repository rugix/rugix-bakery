use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};
use tracing::{debug, warn};

use reportify::bail;
use sidex::types::{Map, Str};

use crate::config::load_config;
use crate::config::repositories::{PathSourceConfig, RepositoryConfig, SourceConfig};
use crate::project::git::{check_out_git_source, compute_git_source_id, SourceId};
use crate::utils::idx_vec::{new_idx_type, IdxVec};
use crate::{paths, BakeryResult};

use super::ProjectRef;

/// Path of repository dependency declarations from the project's root.
///
/// This is not a filesystem path but a chain of aliases used in nested
/// `rugix-repository.toml` declarations.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RepositoryPath(Vec<Str>);

impl RepositoryPath {
    fn root() -> Self {
        Self(Vec::new())
    }

    fn child(&self, alias: &Str) -> Self {
        let mut path = self.0.clone();
        path.push(alias.clone());
        Self(path)
    }
}

impl Display for RepositoryPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.iter().map(Str::as_str).collect::<Vec<_>>().join("/"))
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub struct ProjectRepositories {
    pub repositories: IdxVec<RepositoryIdx, Repository>,
    pub root_repository: RepositoryIdx,
    pub core_repository: RepositoryIdx,
}

impl ProjectRepositories {
    pub fn load(project: &ProjectRef) -> BakeryResult<Self> {
        let core_dir = paths::repositories_dir().join("core");
        Self::load_with_core_dir(project, &core_dir)
    }

    pub(super) fn load_with_core_dir(project: &ProjectRef, core_dir: &Path) -> BakeryResult<Self> {
        let patches = project.config().patch.clone().unwrap_or_default();
        let mut repositories = RepositoriesLoader::new(project.dir(), patches);
        repositories.inputs = project.inputs.clone();
        let core = repositories.load_source(
            SourceConfig::Path(PathSourceConfig {
                path: core_dir.to_string_lossy().into_owned().into(),
            }),
            false,
            &RepositoryPath::root(),
        )?;
        let root = repositories.load_root(
            project.config().repositories.clone().unwrap_or_default(),
            true,
        )?;
        for alias in repositories.unused_patches() {
            warn!(
                "patch for repository {alias} was not applied to any loaded dependency declaration"
            );
        }
        Ok(Self {
            repositories: repositories.repositories,
            root_repository: root,
            core_repository: core,
        })
    }

    /// Iterator over the loaded repositories.
    pub fn iter(&self) -> impl Iterator<Item = (RepositoryIdx, &Repository)> {
        self.repositories.iter()
    }
}

impl std::ops::Index<RepositoryIdx> for ProjectRepositories {
    type Output = Repository;

    fn index(&self, index: RepositoryIdx) -> &Self::Output {
        &self.repositories[index]
    }
}

/// A collection of repositories.
#[derive(Debug)]
struct RepositoriesLoader {
    inputs: Option<std::sync::Arc<crate::inputs::Session>>,
    /// The repositories of the collection.
    repositories: IdxVec<RepositoryIdx, Repository>,
    /// Materialized sources shared by all declaration paths.
    sources: HashMap<SourceId, RepositorySource>,
    /// Sources currently being resolved without descendant patches.
    resolving: HashSet<SourceId>,
    /// Patches replacing declaration sources, keyed by project-relative alias paths.
    patches: Map<Str, SourceConfig>,
    /// Declaration paths of patches that matched at least one declaration.
    used_patches: HashSet<Str>,
    /// Path to the project's root directory.
    root_dir: PathBuf,
}

/// A shared source and the dependency graphs resolved from its manifest.
#[derive(Debug)]
struct RepositorySource {
    source: Source,
    config: RepositoryConfig,
    variants: Vec<RepositoryIdx>,
    unpatched: Option<RepositoryIdx>,
}

impl RepositoriesLoader {
    /// Create an empty collection of repositories.
    pub fn new(root_dir: impl AsRef<Path>, patches: Map<Str, SourceConfig>) -> Self {
        let root_dir = root_dir.as_ref();
        Self {
            inputs: None,
            repositories: IdxVec::new(),
            sources: HashMap::new(),
            resolving: HashSet::new(),
            patches,
            used_patches: HashSet::new(),
            root_dir: root_dir.to_path_buf(),
        }
    }

    /// Declaration paths of patches that did not match any declaration.
    fn unused_patches(&self) -> impl Iterator<Item = &Str> {
        self.patches
            .keys()
            .filter(|alias| !self.used_patches.contains(*alias))
    }

    /// Patch the repository declared at the exact project-relative alias path.
    fn patch_source(&mut self, path: &RepositoryPath, source: SourceConfig) -> SourceConfig {
        let alias = path.to_string();
        let Some(patched) = self.patches.get(alias.as_str()).cloned() else {
            return source;
        };
        self.used_patches.insert(alias.clone().into());
        debug!("patching repository {path} with {:?}", patched);
        patched
    }

    /// Load the repository from the project's root directory.
    ///
    /// The *update* flag indicates whether remote repositories should be updated.
    pub fn load_root(
        &mut self,
        repositories: Map<Str, SourceConfig>,
        update: bool,
    ) -> BakeryResult<RepositoryIdx> {
        let source = Source::materialize(
            SourceConfig::Path(PathSourceConfig { path: "".into() }),
            &self.root_dir,
            update,
        )?;
        let config = RepositoryConfig {
            name: Some("root".into()),
            description: None,
            repositories: Some(repositories),
        };
        self.resolving.insert(source.id.clone());
        let dependencies = self.resolve_dependencies(&config, update, &RepositoryPath::root());
        self.resolving.remove(&source.id);
        let dependencies = dependencies?;
        Ok(self.repositories.push_with(|idx| Repository {
            idx,
            source,
            config,
            repositories: dependencies,
        }))
    }

    /// Load a repository from the given source and resolve its dependencies in this
    /// scope.
    ///
    /// The *update* flag indicates whether remote repositories should be updated.
    pub fn load_source(
        &mut self,
        config: SourceConfig,
        update: bool,
        path: &RepositoryPath,
    ) -> BakeryResult<RepositoryIdx> {
        let source_id = compute_source_id(&config);
        if self.resolving.contains(&source_id) {
            bail!("cycle while loading repository from:\n{:?}", config);
        }
        let entry = match self.sources.entry(source_id.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let source = match (&config, &self.inputs) {
                    (SourceConfig::Git(git), Some(session)) => {
                        let dir = super::git::materialize_snapshot(session, git, &source_id)?;
                        Source {
                            id: source_id.clone(),
                            config: config.clone(),
                            dir,
                        }
                    }
                    _ => Source::materialize(config.clone(), &self.root_dir, update)?,
                };
                let config_path = source.dir.join("rugix-repository.toml");
                let config = load_config(&config_path)?;
                entry.insert(RepositorySource {
                    source,
                    config,
                    variants: Vec::new(),
                    unpatched: None,
                })
            }
        };
        if entry.source.config != config {
            bail!(
                "incompatible repository sources:\n{:?}\n{:?}",
                entry.source.config,
                config,
            );
        }

        // Without descendant patches, every occurrence of this source resolves
        // the same graph. Scoped walks can revisit a source as long as a patch
        // below the current alias path can affect resolution.
        let prefix = format!("{path}/");
        let scoped = self
            .patches
            .keys()
            .any(|key| key.as_str().starts_with(&prefix));
        if !scoped {
            if let Some(idx) = entry.unpatched {
                return Ok(idx);
            }
            self.resolving.insert(source_id.clone());
        }
        let config = entry.config.clone();
        let dependencies = self.resolve_dependencies(&config, update, path);
        if !scoped {
            self.resolving.remove(&source_id);
        }
        let dependencies = dependencies?;
        let entry = self.sources.get_mut(&source_id).expect("source was loaded");
        let idx = match entry
            .variants
            .iter()
            .copied()
            .find(|idx| self.repositories[*idx].repositories == dependencies)
        {
            Some(idx) => idx,
            None => {
                let idx = self.repositories.push_with(|idx| Repository {
                    idx,
                    source: entry.source.clone(),
                    config,
                    repositories: dependencies,
                });
                entry.variants.push(idx);
                idx
            }
        };
        if !scoped {
            entry.unpatched = Some(idx);
        }
        Ok(idx)
    }

    /// Resolve the dependency edges of one repository declaration.
    fn resolve_dependencies(
        &mut self,
        config: &RepositoryConfig,
        update: bool,
        path: &RepositoryPath,
    ) -> BakeryResult<HashMap<String, RepositoryIdx>> {
        let mut repositories = HashMap::new();
        if let Some(dependencies) = &config.repositories {
            for alias in dependencies.keys() {
                if alias.as_str().contains('/') {
                    bail!("repository alias {alias:?} must not contain '/'");
                }
            }
            for (name, source) in dependencies {
                let child_path = path.child(name);
                let source = self.patch_source(&child_path, source.clone());
                repositories.insert(
                    name.to_string(),
                    self.load_source(source, update, &child_path)?,
                );
            }
        }
        Ok(repositories)
    }
}

new_idx_type! {
    /// An index uniquely identifying a repository in [`Repositories`].
    pub RepositoryIdx
}

/// A repository.
#[derive(Debug)]
pub struct Repository {
    /// The index of the repository.
    pub idx: RepositoryIdx,
    /// The source of the repository.
    pub source: Source,
    /// The configuration of the repository.
    pub config: RepositoryConfig,
    /// The repositories used by the repository.
    pub repositories: HashMap<String, RepositoryIdx>,
}

/// A source which has been materialized in a local directory.
#[derive(Debug, Clone)]
pub struct Source {
    /// The id of the source.
    pub id: SourceId,
    /// The definition of the source.
    pub config: SourceConfig,
    /// The directory where the source has been materialized.
    pub dir: PathBuf,
}

impl Source {
    /// Materialize the source within the given project root directory.
    ///
    /// The *update* flag indicates whether remote repositories should be updated.
    pub fn materialize(config: SourceConfig, root_dir: &Path, update: bool) -> BakeryResult<Self> {
        let id = compute_source_id(&config);
        debug!("materializing source {id}");
        let path = match &config {
            SourceConfig::Path(config) => root_dir.join(&config.path),
            SourceConfig::Git(config) => {
                let mut path = root_dir.join(".rugix/repositories");
                path.push(id.as_str());
                check_out_git_source(config, &path, update)?;
                if let Some(repository_path) = &config.dir {
                    path.push(repository_path);
                }
                path
            }
        };
        Ok(Self {
            id,
            config,
            dir: path,
        })
    }
}

/// Compute the globally unique id of the source.
fn compute_source_id(config: &SourceConfig) -> SourceId {
    match config {
        SourceConfig::Path(path_source) => {
            let mut hasher = Sha1::new();
            hasher.update(b"path");
            hasher.update(path_source.path.as_bytes());
            SourceId::from_hash(&hex::encode(&hasher.finalize()[..]))
        }
        SourceConfig::Git(git_source) => compute_git_source_id(git_source),
    }
}

#[cfg(test)]
mod tests {
    use crate::config::repositories::GitSourceConfig;

    use super::*;

    fn loader(patches: &[(&str, SourceConfig)]) -> RepositoriesLoader {
        loader_at(Path::new(""), patches)
    }

    /// A loader rooted at the given directory with the given patches.
    fn loader_at(dir: &Path, patches: &[(&str, SourceConfig)]) -> RepositoriesLoader {
        let patches = ordered_map(patches);
        RepositoriesLoader::new(dir, patches)
    }

    /// Ordered source declarations used for a root repository.
    fn root_sources(declarations: &[(&str, SourceConfig)]) -> Map<Str, SourceConfig> {
        ordered_map(declarations)
    }

    fn ordered_map(declarations: &[(&str, SourceConfig)]) -> Map<Str, SourceConfig> {
        declarations
            .iter()
            .map(|(alias, config)| ((*alias).into(), config.clone()))
            .collect::<Map<Str, _>>()
    }

    fn path(path: &str) -> RepositoryPath {
        RepositoryPath(path.split('/').map(Str::from).collect())
    }

    fn git_source(url: &str, dir: Option<&str>) -> SourceConfig {
        SourceConfig::Git(GitSourceConfig {
            url: url.into(),
            tag: None,
            branch: None,
            rev: None,
            dir: dir.map(Into::into),
        })
    }

    fn path_source(path: &str) -> SourceConfig {
        SourceConfig::Path(PathSourceConfig { path: path.into() })
    }

    /// Create a repository directory with the given manifest content.
    fn write_repository(dir: &Path, manifest: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("rugix-repository.toml"), manifest).unwrap();
    }

    /// The aliases of unused patches, in declaration order.
    fn unused_aliases(loader: &RepositoriesLoader) -> Vec<String> {
        loader
            .unused_patches()
            .map(|alias| alias.to_string())
            .collect()
    }

    struct LoadedRepositories {
        loader: RepositoriesLoader,
        root: RepositoryIdx,
        root_dir: PathBuf,
    }

    impl LoadedRepositories {
        fn load(
            root_dir: &Path,
            declarations: &[(&str, SourceConfig)],
            patches: &[(&str, SourceConfig)],
        ) -> Self {
            let mut loader = loader_at(root_dir, patches);
            let root = loader.load_root(root_sources(declarations), false).unwrap();
            Self {
                loader,
                root,
                root_dir: root_dir.to_path_buf(),
            }
        }

        fn repository_idx(&self, path: &str) -> RepositoryIdx {
            path.split('/').fold(self.root, |current, alias| {
                self.loader.repositories[current]
                    .repositories
                    .get(alias)
                    .copied()
                    .unwrap_or_else(|| panic!("unable to resolve declaration path {path}"))
            })
        }

        fn assert_source_dir(&self, path: &str, expected: &str) {
            let source_dir = &self.loader.repositories[self.repository_idx(path)]
                .source
                .dir;
            assert_eq!(
                source_dir,
                &self.root_dir.join(expected),
                "unexpected source for declaration {path}"
            );
        }

        fn assert_same_repository(&self, left: &str, right: &str) {
            assert_eq!(
                self.repository_idx(left),
                self.repository_idx(right),
                "declarations {left} and {right} should share a repository"
            );
        }

        fn assert_unused_patches(&self, expected: &[&str]) {
            assert_eq!(
                unused_aliases(&self.loader),
                expected
                    .iter()
                    .map(|path| (*path).to_owned())
                    .collect::<Vec<_>>()
            );
        }
    }

    macro_rules! assert_sources {
        ($loaded:ident { $($path:literal => $source:literal),* $(,)? }) => {
            $(
                $loaded.assert_source_dir($path, $source);
            )*
        };
    }

    macro_rules! repository_graph {
        (@source path $path:literal) => {
            path_source($path)
        };
        (@source git $url:literal) => {
            git_source($url, None)
        };
        (
            $(repo $repository:literal {
                $($alias:ident = path $dependency:literal;)*
            })*
            root {
                $($root_alias:ident = $root_kind:ident $root_source:literal;)*
            }
            patches {
                $($patch:literal = $patch_kind:ident $patch_source:literal;)*
            }
        ) => {{
            let dir = tempfile::tempdir().unwrap();
            $(
                write_repository(
                    &dir.path().join($repository),
                    concat!(
                        "[repositories]\n",
                        $(
                            stringify!($alias),
                            " = { path = \"",
                            $dependency,
                            "\" }\n"
                        )*
                    ),
                );
            )*
            let loaded = LoadedRepositories::load(
                dir.path(),
                &[
                    $((
                        stringify!($root_alias),
                        repository_graph!(@source $root_kind $root_source),
                    )),*
                ],
                &[
                    $((
                        $patch,
                        repository_graph!(@source $patch_kind $patch_source),
                    )),*
                ],
            );
            (dir, loaded)
        }};
    }

    fn assert_verbatim_patch(declaration: SourceConfig, patch: SourceConfig) {
        let mut loader = loader(&[("dep", patch.clone())]);

        assert_eq!(loader.patch_source(&path("dep"), declaration), patch);
        assert_eq!(unused_aliases(&loader), Vec::<String>::new());
    }

    #[test]
    fn git_patch_drops_the_original_directory() {
        assert_verbatim_patch(
            git_source("https://github.com/x/repo", Some("unipi")),
            path_source("../recipes"),
        );
    }

    #[test]
    fn path_declaration_can_be_patched_to_a_git_source() {
        assert_verbatim_patch(
            path_source("../dep"),
            git_source("https://github.com/x/repo", Some("unipi")),
        );
    }

    #[test]
    fn root_aliases_cannot_contain_path_separators() {
        let dir = tempfile::tempdir().unwrap();
        let mut loader = loader_at(dir.path(), &[]);

        let error = loader
            .load_root(
                root_sources(&[
                    ("good", git_source("https://invalid.example/repo.git", None)),
                    ("a/b", path_source("unused")),
                ]),
                false,
            )
            .unwrap_err();

        let report = format!("{error:?}");
        assert!(report.contains("must not contain '/'"), "{report}");
    }

    #[test]
    fn nested_aliases_cannot_contain_path_separators() {
        let dir = tempfile::tempdir().unwrap();
        write_repository(
            &dir.path().join("parent"),
            r#"
        [repositories]
        "a/b" = { path = "unused" }
        "#,
        );
        let mut loader = loader_at(dir.path(), &[]);

        let error = loader
            .load_root(root_sources(&[("parent", path_source("parent"))]), false)
            .unwrap_err();

        let report = format!("{error:?}");
        assert!(report.contains("must not contain '/'"), "{report}");
    }

    /// Unmatched declaration paths pass through and remain unused.
    #[test]
    fn unmatched_paths_pass_through_and_stay_unused() {
        let mut loader = loader(&[
            ("dep", path_source("../recipes")),
            ("other", path_source("../unused")),
        ]);
        let declaration = git_source("https://invalid.example/repo.git", None);
        assert_eq!(
            loader.patch_source(&path("unknown"), declaration.clone()),
            declaration
        );
        assert_eq!(unused_aliases(&loader), ["dep", "other"]);
        assert_eq!(
            loader.patch_source(
                &path("dep"),
                git_source("https://invalid.example/repo.git", None),
            ),
            path_source("../recipes")
        );
        assert_eq!(unused_aliases(&loader), ["other"]);
    }

    /// The root table's Git repository is patched with a local path source.
    #[test]
    fn root_table_is_patched() {
        let (_dir, loaded) = repository_graph! {
            repo "dep" {}

            root {
                dep = git "https://invalid.example/repo.git";
            }

            patches {
                "dep" = path "dep";
            }
        };

        assert_sources!(loaded {
            "dep" => "dep",
        });
        loaded.assert_unused_patches(&[]);
    }

    /// A transitive patch requires the complete alias path.
    #[test]
    fn transitive_table_is_patched() {
        let (_dir, loaded) = repository_graph! {
            repo "mid" {
                dep = path "unpatched-dep";
            }
            repo "dep" {}

            root {
                mid = path "mid";
            }

            patches {
                "mid/dep" = path "dep";
            }
        };

        assert_sources!(loaded {
            "mid/dep" => "dep",
        });
        loaded.assert_unused_patches(&[]);
    }

    /// Shorthand aliases cannot leak into transitively nested declarations.
    #[test]
    fn shorthand_patch_affects_only_the_root_declaration() {
        let (_dir, loaded) = repository_graph! {
            repo "mid" {
                dep = path "regular-dep";
            }
            repo "patched-dep" {}
            repo "regular-dep" {}

            root {
                dep = git "https://invalid.example/repo.git";
                mid = path "mid";
            }

            patches {
                "dep" = path "patched-dep";
            }
        };

        assert_sources!(loaded {
            "mid/dep" => "regular-dep",
        });
        loaded.assert_unused_patches(&[]);
    }

    /// Patches address declarations at arbitrary depth within a chain.
    #[test]
    fn deeply_nested_patch_targets_its_exact_path() {
        let (_dir, loaded) = repository_graph! {
            repo "a" {
                b = path "b";
            }
            repo "b" {
                c = path "unpatched-c";
            }
            repo "patched-c" {}

            root {
                a = path "a";
            }

            patches {
                "a/b/c" = path "patched-c";
            }
        };

        assert_sources!(loaded {
            "a/b/c" => "patched-c",
        });
        loaded.assert_unused_patches(&[]);
    }

    /// Identical short names in different subtrees can be patched separately.
    #[test]
    fn same_named_nested_repositories_resolve_independently() {
        let (_dir, loaded) = repository_graph! {
            repo "first" {
                dep = path "unpatched-first-dep";
            }
            repo "second" {
                dep = path "second-dep";
            }
            repo "patched" {}
            repo "second-dep" {}

            root {
                first = path "first";
                second = path "second";
            }

            patches {
                "first/dep" = path "patched";
            }
        };

        assert_sources!(loaded {
            "first/dep" => "patched",
            "second/dep" => "second-dep",
        });
    }

    /// Full-path patches to the same source collapse into one repository.
    #[test]
    fn two_scopes_patched_to_the_same_source_merge() {
        let (_dir, loaded) = repository_graph! {
            repo "mid" {
                dep = path "unpatched-dep";
            }
            repo "dep" {}

            root {
                dep = git "https://invalid.example/repo.git";
                mid = path "mid";
            }

            patches {
                "dep" = path "dep";
                "mid/dep" = path "dep";
            }
        };

        loaded.assert_same_repository("dep", "mid/dep");
        loaded.assert_unused_patches(&[]);
    }

    /// Distinct patches are honored when two aliases share the same source.
    #[test]
    fn shared_source_resolves_each_alias_independently() {
        let (_dir, loaded) = repository_graph! {
            repo "shared" {
                dep = path "default";
            }
            repo "patch-a" {}
            repo "patch-b" {}

            root {
                a = path "shared";
                b = path "shared";
            }

            patches {
                "a/dep" = path "patch-a";
                "b/dep" = path "patch-b";
            }
        };

        assert_sources!(loaded {
            "a/dep" => "patch-a",
            "b/dep" => "patch-b",
        });
        loaded.assert_unused_patches(&[]);
    }

    /// A patch under one alias leaves the other alias alone in either order.
    #[test]
    fn one_sided_patch_is_independent_of_declaration_order() {
        let dir = tempfile::tempdir().unwrap();
        write_repository(
            &dir.path().join("shared"),
            r#"
[repositories]
dep = { path = "default" }
"#,
        );
        write_repository(&dir.path().join("default"), "");
        write_repository(&dir.path().join("patched"), "");

        for aliases in [["a", "b"], ["b", "a"]] {
            let declarations = aliases.map(|alias| (alias, path_source("shared")));
            let loaded = LoadedRepositories::load(
                dir.path(),
                &declarations,
                &[("a/dep", path_source("patched"))],
            );
            assert_sources!(loaded {
                "a/dep" => "patched",
                "b/dep" => "default",
            });
            loaded.assert_unused_patches(&[]);
        }
    }

    /// Self-referential declarations still report a cycle.
    #[test]
    fn cycles_are_still_detected() {
        let dir = tempfile::tempdir().unwrap();
        write_repository(
            &dir.path().join("cycle"),
            r#"
            [repositories]
            cycle = { path = "cycle" }
            "#,
        );
        let mut loader = loader_at(dir.path(), &[]);
        assert!(loader
            .load_root(root_sources(&[("cycle", path_source("cycle"))]), false)
            .is_err());
    }
}
