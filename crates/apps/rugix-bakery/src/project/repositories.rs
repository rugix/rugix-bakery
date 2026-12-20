use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};
use tracing::{debug, warn};

use reportify::{bail, ResultExt};
use sidex::types::{Map, Str};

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
            repositories: repositories.repositories.map(|_, repo| repo.unwrap()),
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
    /// The repositories of the collection.
    repositories: IdxVec<RepositoryIdx, Option<Repository>>,
    /// Table for finding repositories by their source.
    source_to_repository: HashMap<SourceId, RepositoryIdx>,
    /// Patches replacing declaration sources, keyed by project-relative alias paths.
    patches: Map<Str, SourceConfig>,
    /// Declaration paths of patches that matched at least one declaration.
    used_patches: HashSet<Str>,
    /// Path to the project's root directory.
    root_dir: PathBuf,
}

impl RepositoriesLoader {
    /// Create an empty collection of repositories.
    pub fn new(root_dir: impl AsRef<Path>, patches: Map<Str, SourceConfig>) -> Self {
        let root_dir = root_dir.as_ref();
        Self {
            repositories: IdxVec::new(),
            source_to_repository: HashMap::new(),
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
        self.load_repository(
            Source::materialize(
                SourceConfig::Path(PathSourceConfig { path: "".into() }),
                &self.root_dir,
                update,
            )?,
            RepositoryConfig {
                name: Some("root".to_owned().into()),
                description: None,
                repositories: Some(repositories),
            },
            update,
            &RepositoryPath::root(),
        )
    }

    /// Load a repository from the given source and return its id.
    ///
    /// The *update* flag indicates whether remote repositories should be updated.
    pub fn load_source(
        &mut self,
        config: SourceConfig,
        update: bool,
        path: &RepositoryPath,
    ) -> BakeryResult<RepositoryIdx> {
        let source_id = compute_source_id(&config);
        if let Some(id) = self.source_to_repository.get(&source_id).cloned() {
            let Some(repository) = &self.repositories[id] else {
                bail!("cycle while loading repository from:\n{:?}", config);
            };
            if repository.source.config == config {
                Ok(id)
            } else {
                bail!(
                    "incompatible repository sources:\n{:?}\n{:?}",
                    repository.source.config,
                    config,
                );
            }
        } else {
            let source = Source::materialize(config.clone(), &self.root_dir, update)?;
            let config_path = source.dir.join("rugix-repository.toml");
            let config =
                toml::from_str(&std::fs::read_to_string(&config_path).whatever_with(|_| {
                    format!("reading repository configuration from {config_path:?}")
                })?)
                .whatever_with(|_| {
                    format!("unable to parse repository configuration file {config_path:?}")
                })?;
            self.load_repository(source, config, update, path)
        }
    }

    /// Load a repository from an already materialized source and given config.
    fn load_repository(
        &mut self,
        source: Source,
        config: RepositoryConfig,
        update: bool,
        path: &RepositoryPath,
    ) -> BakeryResult<RepositoryIdx> {
        if let Some(dependencies) = &config.repositories {
            for alias in dependencies.keys() {
                if alias.as_str().contains('/') {
                    bail!("repository alias {alias:?} must not contain '/'");
                }
            }
        }

        if self.source_to_repository.contains_key(&source.id) {
            bail!("repository from {} has already been loaded", source.id);
        }
        debug!("loading repository from source {}", source.id);
        let idx = RepositoryIdx(self.repositories.len());
        self.repositories.push(None);
        self.source_to_repository.insert(source.id.clone(), idx);
        let mut repositories = HashMap::new();
        if let Some(dependencies) = &config.repositories {
            for (name, source) in dependencies {
                let child_path = path.child(name);
                let source = self.patch_source(&child_path, source.clone());
                repositories.insert(name.clone(), self.load_source(source, update, &child_path)?);
            }
        }
        let repository = Repository {
            idx,
            source,
            config,
            repositories: repositories
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect::<::std::collections::HashMap<_, _>>(),
        };
        self.repositories[idx] = Some(repository);
        Ok(idx)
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
                    .as_ref()
                    .unwrap()
                    .repositories
                    .get(alias)
                    .copied()
                    .unwrap_or_else(|| panic!("unable to resolve declaration path {path}"))
            })
        }

        fn assert_source_dir(&self, path: &str, expected: &str) {
            let source_dir = &self.loader.repositories[self.repository_idx(path)]
                .as_ref()
                .unwrap()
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

    fn assert_shared_source_order(
        declaration_order: [&str; 2],
        expected_patch: &str,
        expected_unused: &str,
    ) {
        let dir = tempfile::tempdir().unwrap();
        write_repository(
            &dir.path().join("shared"),
            r#"
            [repositories]
            dep = { path = "unpatched-dep" }
            "#,
        );
        write_repository(&dir.path().join("patch-a"), r#"name = "a""#);
        write_repository(&dir.path().join("patch-b"), r#"name = "b""#);
        let declarations = declaration_order.map(|alias| (alias, path_source("shared")));
        let loaded = LoadedRepositories::load(
            dir.path(),
            &declarations,
            &[
                ("a/dep", path_source("patch-a")),
                ("b/dep", path_source("patch-b")),
            ],
        );

        loaded.assert_same_repository("a", "b");
        loaded.assert_source_dir("a/dep", expected_patch);
        loaded.assert_unused_patches(&[expected_unused]);
    }

    #[test]
    fn shared_source_uses_a_patch_when_a_loads_first() {
        assert_shared_source_order(["a", "b"], "patch-a", "b/dep");
    }

    #[test]
    fn shared_source_uses_b_patch_when_b_loads_first() {
        assert_shared_source_order(["b", "a"], "patch-b", "a/dep");
    }

    #[test]
    fn one_sided_patch_is_used_when_its_declaration_loads_first() {
        let (_dir, loaded) = repository_graph! {
            repo "shared" {
                dep = path "default";
            }
            repo "default" {}
            repo "patched" {}

            root {
                a = path "shared";
                b = path "shared";
            }

            patches {
                "a/dep" = path "patched";
            }
        };

        loaded.assert_same_repository("a", "b");
        assert_sources!(loaded {
            "a/dep" => "patched",
            "b/dep" => "patched",
        });
        loaded.assert_unused_patches(&[]);
    }

    #[test]
    fn one_sided_patch_is_skipped_when_another_declaration_loads_first() {
        let (_dir, loaded) = repository_graph! {
            repo "shared" {
                dep = path "default";
            }
            repo "default" {}
            repo "patched" {}

            root {
                b = path "shared";
                a = path "shared";
            }

            patches {
                "a/dep" = path "patched";
            }
        };

        loaded.assert_same_repository("a", "b");
        assert_sources!(loaded {
            "a/dep" => "default",
            "b/dep" => "default",
        });
        loaded.assert_unused_patches(&["a/dep"]);
    }

    /// Cycle placeholders still reject self-referential declarations.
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
