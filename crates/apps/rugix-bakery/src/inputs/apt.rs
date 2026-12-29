//! Record APT acquisitions before dpkg or a cleanup step can remove the files.
//!
//! APT still solves dependencies, checks signatures and verifies package hashes.
//! Its native HTTP(S) method handles downloads. We advertise serial requests so
//! each completion can be associated with the corresponding lock entry.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Stdio};

use reportify::{bail, whatever, ResultExt};

use super::{helper, Store, MOUNT};
use crate::config::inputs::InputKind;
use crate::BakeryResult;

const METHODS: &str = "/usr/lib/apt/methods";

/// Prepare the same native helper for host tools and foreign-architecture chroots.
pub fn prepare(store: &Store) -> BakeryResult<()> {
    let dir = store.0.join("tools");
    let bin = store.0.join("bin");
    fs::create_dir_all(&bin).whatever("unable to create input bin directory")?;
    if dir.exists() {
        fs::remove_dir_all(&dir).whatever("unable to reset input helpers")?;
    }
    fs::create_dir_all(&dir).whatever("unable to create input helper directory")?;
    if bin.join("rugix-lock").exists() {
        fs::remove_file(bin.join("rugix-lock")).whatever("unable to replace input helper")?;
    }
    fs::copy(
        std::env::current_exe().whatever("unable to locate input helper")?,
        bin.join("rugix-lock"),
    )
    .whatever("unable to install input helper")?;
    for name in ["http", "https"] {
        symlink("../bin/rugix-lock", dir.join(name)).whatever("unable to install APT helper")?;
    }
    for name in [
        "copy",
        "file",
        "cdrom",
        "ftp",
        "gpgv",
        "sqv",
        "mirror",
        "mirror+copy",
        "mirror+file",
        "mirror+ftp",
        "mirror+http",
        "mirror+https",
        "rred",
        "rsh",
        "ssh",
        "store",
    ] {
        symlink(Path::new(METHODS).join(name), dir.join(name))
            .whatever("unable to link APT method")?;
    }
    let validity = if store.locked()? {
        "Acquire::Check-Valid-Until \"false\";"
    } else {
        ""
    };
    fs::write(
        store.0.join("apt.conf"),
        format!("Dir::Bin::Methods \"{MOUNT}/tools\";\n{validity}\n"),
    )
    .whatever("unable to configure APT")
}

/// Proxy one APT method conversation. No acquisition runs on a replay hit.
pub fn run(program: &Path) -> BakeryResult<()> {
    let method = program.file_name().expect("APT invokes a named method");
    let store = Store(
        program
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| whatever!("invalid method directory"))?
            .to_owned(),
    );
    let mut child = Command::new(Path::new(METHODS).join(method))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .whatever("unable to start APT method")?;
    let mut writer = child.stdin.take().expect("piped input");
    let mut reader = BufReader::new(child.stdout.take().expect("piped output"));
    let capabilities =
        message(&mut reader)?.ok_or_else(|| whatever!("missing APT method capabilities"))?;
    send(&capabilities.replace("Pipeline: true\n", ""))?;
    let mut stdin = io::stdin().lock();
    while let Some(request) = message(&mut stdin)? {
        if request.starts_with("601 ") {
            writer
                .write_all(request.as_bytes())
                .whatever("unable to configure APT method")?;
            continue;
        }
        if !request.starts_with("600 ") {
            bail!("unsupported APT request");
        }
        let uri = field(&request, "URI")?;
        helper::validate_lockable_url(uri)?;
        let destination = Path::new(field(&request, "Filename")?);
        let mut acquired = false;
        let mut failure = None;
        let result = store.resolve("apt", InputKind::Apt, uri, |_, path| {
            // An IMS hit has no file. Always request a full response when acquiring a file.
            for line in request
                .lines()
                .filter(|line| !line.starts_with("Last-Modified:"))
            {
                writeln!(writer, "{line}").whatever("unable to forward APT acquisition")?;
            }
            loop {
                let response =
                    message(&mut reader)?.ok_or_else(|| whatever!("APT method terminated"))?;
                match response.split_whitespace().next().unwrap_or_default() {
                    "201" => {
                        acquired = true;
                        fs::copy(destination, path).whatever("unable to retain APT download")?;
                        return Ok(None);
                    }
                    "103" => {
                        let redirect = field(&response, "New-URI")?;
                        helper::validate_lockable_url(redirect)?;
                        return Ok(Some(redirect.to_owned()));
                    }
                    "400"
                        if field(&response, "FailReason").ok() == Some("HttpError404")
                            || field(&response, "Message")
                                .is_ok_and(|msg| msg.starts_with("404 ")) =>
                    {
                        return Ok(Some("404".into()))
                    }
                    "400" | "401" => {
                        failure = Some(response);
                        bail!("APT acquisition failed");
                    }
                    _ => send(&response)?,
                }
            }
        });
        if let Some(response) = failure {
            send(&response)?;
            continue;
        }
        let entry = result?;
        match entry.value.as_deref() {
            Some("404") => send(&format!(
                "400 URI Failure\nURI: {uri}\nMessage: 404 Not Found\nFailReason: HttpError404\n\n"
            ))?,
            Some(redirect) => send(&format!(
                "103 Redirect\nURI: {uri}\nNew-URI: {redirect}\n\n"
            ))?,
            None => {
                let digest = entry
                    .sha256
                    .as_deref()
                    .ok_or_else(|| whatever!("missing APT file digest"))?;
                let file = store.blob(digest)?;
                // The native method has already written the file as _apt. Reopening
                // it with O_CREAT in a sticky directory can fail even for root.
                let size = if acquired {
                    fs::metadata(destination)
                        .whatever("missing acquired APT file")?
                        .len()
                } else {
                    let parent = destination
                        .parent()
                        .ok_or_else(|| whatever!("invalid APT destination"))?;
                    let temp = tempfile::NamedTempFile::new_in(parent)
                        .whatever("unable to stage APT file")?;
                    let size =
                        fs::copy(&file, temp.path()).whatever("unable to restore APT file")?;
                    temp.persist(destination)
                        .whatever("unable to publish APT file")?;
                    size
                };
                send(&format!("201 URI Done\nURI: {uri}\nFilename: {}\nSize: {size}\nSHA256-Hash: {digest}\n\n",destination.display()))?;
            }
        }
    }
    drop(writer);
    if !child
        .wait()
        .whatever("unable to reap APT method")?
        .success()
    {
        bail!("APT method failed");
    }
    Ok(())
}

fn message(reader: &mut impl BufRead) -> BakeryResult<Option<String>> {
    let mut message = String::new();
    while reader
        .read_line(&mut message)
        .whatever("unable to read APT message")?
        != 0
    {
        if message.ends_with("\n\n") {
            return Ok(Some(message));
        }
    }
    Ok(None)
}

fn field<'a>(message: &'a str, name: &str) -> BakeryResult<&'a str> {
    message
        .lines()
        .filter_map(|line| line.split_once(": "))
        .find_map(|(key, value)| (key == name).then_some(value))
        .ok_or_else(|| whatever!("missing APT field {name}"))
}

fn send(message: &str) -> BakeryResult<()> {
    let mut writer = io::stdout().lock();
    writer
        .write_all(message.as_bytes())
        .and_then(|_| writer.flush())
        .whatever("unable to reply to APT")
}
