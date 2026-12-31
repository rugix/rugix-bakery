//! The rugix-build helper, also available in isolated rules and recipe chroots.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs};

use clap::Parser;
use reportify::{bail, whatever, ResultExt};
use url::Url;

use super::{Acquisition, Store};
use crate::config::inputs::InputKind;
use crate::BakeryResult;

#[derive(Parser)]
#[command(
    name = "rugix-build",
    about = "Interact with Rugix Bakery from a rule or recipe"
)]
enum Helper {
    /// Register software that ships in an artifact.
    #[command(subcommand)]
    Component(crate::components::Command),
    /// Save Debian copyright files before removing documentation in a run step.
    SaveLicenses,
    /// Resolve an input once and reuse the result.
    #[command(subcommand)]
    Lock(Lock),
    /// Retain an existing input and check it against the lockfile.
    #[command(subcommand)]
    Record(Record),
}

#[derive(clap::Subcommand)]
enum Record {
    /// Record a UTF-8 string.
    Value {
        name: String,
        #[arg(allow_hyphen_values = true)]
        value: String,
        #[arg(long, default_value = "")]
        request: String,
    },
    /// Record the bytes of a regular file.
    File {
        name: String,
        path: PathBuf,
        #[arg(long, default_value = "")]
        request: String,
    },
}

#[derive(clap::Subcommand)]
enum Lock {
    /// Generate a persistent project identity.
    Generate {
        name: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Resolve a request to a string.
    Resolve {
        name: String,
        #[arg(long, default_value = "")]
        request: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Save a command's stdout as a file.
    File {
        name: String,
        #[arg(long, default_value = "")]
        request: String,
        #[arg(long)]
        output: PathBuf,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Download a file and verify its content.
    Fetch {
        name: String,
        #[arg(long)]
        url: String,
        #[arg(long)]
        output: PathBuf,
    },
}

pub fn run() -> BakeryResult<()> {
    match Helper::parse() {
        Helper::Component(command) => command.run(),
        Helper::SaveLicenses => crate::rules::licenses::save(),
        Helper::Lock(lock) => {
            let (store, scope) = input_store()?;
            lock_input(store, scope, lock)
        }
        Helper::Record(record) => {
            let (store, scope) = input_store()?;
            let (name, request, kind) = match &record {
                Record::Value { name, request, .. } => (name, request, InputKind::Value),
                Record::File { name, request, .. } => (name, request, InputKind::File),
            };
            store.acquire(
                &format!("{scope}/{name}"),
                kind,
                request,
                Acquisition::Record,
                |_, file| match &record {
                    Record::Value { value, .. } => Ok(Some(value.clone())),
                    Record::File { path, .. } => {
                        if !fs::metadata(path)
                            .whatever_with(|_| format!("unable to inspect {path:?}"))?
                            .is_file()
                        {
                            bail!("expected a regular file at {path:?}");
                        }
                        fs::copy(path, file).whatever("unable to stage recorded file")?;
                        Ok(None)
                    }
                },
            )?;
            Ok(())
        }
    }
}

pub(crate) fn input_store() -> BakeryResult<(Store, String)> {
    let store = Store(
        env::var_os("RUGIX_INPUTS")
            .ok_or_else(|| whatever!("rugix-build requires a build with --lock or --frozen"))?
            .into(),
    );
    let scope = env::var("RUGIX_INPUT_SCOPE").whatever("missing input scope")?;
    Ok((store, scope))
}

fn lock_input(store: Store, scope: String, lock: Lock) -> BakeryResult<()> {
    let (name, kind, request, command) = match lock {
        Lock::Generate { name, command } => (
            format!("id/{name}"),
            InputKind::Generated,
            String::new(),
            command,
        ),
        Lock::Resolve {
            name,
            request,
            command,
        } => (
            format!("{scope}/{name}"),
            InputKind::Value,
            request,
            command,
        ),
        Lock::Fetch { name, url, output } => {
            return store.fetch(&format!("{scope}/{name}"), &url, &output)
        }
        Lock::File {
            name,
            request,
            output,
            command,
        } => {
            let entry = store.resolve(
                &format!("{scope}/{name}"),
                InputKind::File,
                &request,
                |_, path| {
                    let file = fs::File::create(path).whatever("unable to stage input")?;
                    let status = Command::new(&command[0])
                        .args(&command[1..])
                        .stdout(Stdio::from(file))
                        .status()
                        .whatever("unable to run input resolver")?;
                    if !status.success() {
                        bail!("file resolver for {name} failed");
                    }
                    Ok(None)
                },
            )?;
            return super::restore(&store.file(&entry)?, &output).map(|_| ());
        }
    };
    let entry = store.resolve(&name, kind, &request, |_, _| {
        let output = Command::new(&command[0])
            .args(&command[1..])
            .stderr(Stdio::inherit())
            .output()
            .whatever("unable to run value resolver")?;
        if !output.status.success() {
            bail!("value resolver for {name} failed");
        }
        let mut value =
            String::from_utf8(output.stdout).whatever("resolved value must be UTF-8")?;
        if kind == InputKind::Value {
            // Match shell command substitution when a script records the same value.
            value.truncate(value.trim_end_matches('\n').len());
        }
        Ok(Some(value))
    })?;
    std::io::stdout()
        .write_all(
            entry
                .value
                .as_deref()
                .ok_or_else(|| whatever!("missing locked value"))?
                .as_bytes(),
        )
        .whatever("unable to return locked value")
}

impl Store {
    pub fn fetch(&self, name: &str, url: &str, output: &Path) -> BakeryResult<()> {
        validate_lockable_url(url)?;
        let entry = self.resolve(name, InputKind::File, url, |_, path| {
            let status = Command::new("curl")
                .args(["-fsSL", "--retry", "3", "-o"])
                .arg(path)
                .arg("--")
                .arg(url)
                .status()
                .whatever("unable to start curl")?;
            if !status.success() {
                bail!("unable to download {url}");
            }
            Ok(None)
        })?;
        super::restore(&self.file(&entry)?, output).map(|_| ())
    }
}

/// Keep ephemeral credentials and signed URLs out of durable records.
pub fn validate_lockable_url(raw: &str) -> BakeryResult<()> {
    let url = Url::parse(raw).whatever("invalid input URL")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("locked URLs must not contain credentials, queries or fragments. Use rugix-build lock file for authenticated downloads");
    }
    Ok(())
}
