//! The rugix-lock helper, also available in isolated rules and recipe chroots.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs};

use clap::Parser;
use reportify::{bail, whatever, ResultExt};
use url::Url;

use super::Store;
use crate::config::inputs::InputKind;
use crate::BakeryResult;

#[derive(Parser)]
enum Helper {
    /// Generate a persistent project identity.
    Generate {
        name: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Resolve a request to a string.
    Resolve {
        name: String,
        #[arg(long)]
        request: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Save a command's stdout as a file.
    File {
        name: String,
        #[arg(long)]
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
    let store = Store(
        env::var_os("RUGIX_INPUTS")
            .ok_or_else(|| whatever!("rugix-lock requires a build with --lock or --locked"))?
            .into(),
    );
    let scope = env::var("RUGIX_INPUT_SCOPE").whatever("missing input scope")?;
    let (name, kind, request, command) = match Helper::parse() {
        Helper::Generate { name, command } => (
            format!("id/{name}"),
            InputKind::Generated,
            String::new(),
            command,
        ),
        Helper::Resolve {
            name,
            request,
            command,
        } => (
            format!("{scope}/{name}"),
            InputKind::Value,
            request,
            command,
        ),
        Helper::Fetch { name, url, output } => {
            return store.fetch(&format!("{scope}/{name}"), &url, &output)
        }
        Helper::File {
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
            return copy(&store.file(&entry)?, &output);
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
        Ok(Some(
            String::from_utf8(output.stdout).whatever("resolved value must be UTF-8")?,
        ))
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
        copy(&self.file(&entry)?, output)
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
        bail!("locked URLs must not contain credentials, queries or fragments. Use rugix-lock file for authenticated downloads");
    }
    Ok(())
}

fn copy(source: &Path, output: &Path) -> BakeryResult<()> {
    fs::copy(source, output).whatever("unable to copy locked input")?;
    Ok(())
}
