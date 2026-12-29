//! Paragraphs of Debian control files, such as the dpkg database and source indexes.

use std::collections::HashMap;

use reportify::{bail, whatever, ResultExt};
use url::Url;

use crate::BakeryResult;

use super::download::RemoteFile;

/// Fields of a paragraph by their lowercase names.
pub struct Paragraph(HashMap<String, String>);

impl Paragraph {
    pub fn get(&self, field: &str) -> Option<&str> {
        self.0.get(field).map(String::as_str)
    }

    pub fn require(&self, field: &str) -> BakeryResult<&str> {
        self.get(field)
            .ok_or_else(|| whatever!("control paragraph has no field {field:?}"))
    }

    /// Files of a source package that are listed with their SHA-256 digests.
    pub fn files(&self, directory: &Url) -> BakeryResult<Vec<RemoteFile>> {
        let files = self
            .require("checksums-sha256")?
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                let mut columns = line.split_whitespace();
                let (Some(sha256), Some(_size), Some(name)) =
                    (columns.next(), columns.next(), columns.next())
                else {
                    return Err(whatever!("invalid source file entry {line:?}"));
                };
                RemoteFile::new(directory, name, sha256)
            })
            .collect::<BakeryResult<Vec<_>>>()?;
        if files.is_empty() {
            bail!("source package has no files");
        }
        Ok(files)
    }
}

/// Parse the paragraphs of a control file.
///
/// Signed files are supported, but their signatures are not verified.
pub fn paragraphs(content: &str) -> impl Iterator<Item = Paragraph> + '_ {
    content.split("\n\n").map(|paragraph| {
        let mut fields = HashMap::new();
        let mut current = None;
        for line in paragraph.lines() {
            if line.starts_with([' ', '\t']) {
                if let Some(value) = current.as_ref().and_then(|name| fields.get_mut(name)) {
                    let value: &mut String = value;
                    value.push('\n');
                    value.push_str(line.trim());
                }
            } else if let Some((name, value)) = line.split_once(':') {
                let name = name.to_ascii_lowercase();
                fields.insert(name.clone(), value.trim().to_owned());
                current = Some(name);
            }
        }
        Paragraph(fields)
    })
}

/// Join a file name or relative directory to the URL of a directory.
pub fn join_url(directory: &Url, path: &str) -> BakeryResult<Url> {
    let base = directory.as_str().trim_end_matches('/');
    format!("{base}/{path}")
        .parse::<Url>()
        .whatever_with(|_| format!("invalid path {path:?} in source index"))
}
