//! Verified and cached downloads of source files.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reportify::{bail, whatever, ResultExt};
use reqwest::blocking::{Client, Response};
use reqwest::StatusCode;
use url::Url;

use crate::BakeryResult;

use super::control::join_url;

/// Attempts to download a file before giving up on a failing server.
const ATTEMPTS: u32 = 5;

/// A file with a known digest.
#[derive(Clone)]
pub struct RemoteFile {
    pub name: String,
    pub url: Url,
    /// Lowercase hexadecimal digest.
    pub sha256: String,
}

impl RemoteFile {
    /// Describe a file in a remote directory.
    pub fn new(directory: &Url, name: &str, sha256: &str) -> BakeryResult<Self> {
        let url = join_url(directory, name)?;
        Self::with_url(name, url, sha256)
    }

    /// Describe a file whose URL does not end with its name.
    pub fn with_url(name: &str, url: Url, sha256: &str) -> BakeryResult<Self> {
        // Both values originate from remote indexes and become path components.
        if name.is_empty() || name.starts_with('.') || name.contains('/') {
            bail!("invalid source file name {name:?}");
        }
        let sha256 = sha256.to_ascii_lowercase();
        if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            bail!("invalid SHA-256 digest of source file {name:?}");
        }
        Ok(Self {
            name: name.to_owned(),
            url,
            sha256,
        })
    }
}

/// HTTP client with a cache of files by digest.
pub struct Downloader {
    client: Client,
    cache: PathBuf,
}

impl Downloader {
    pub fn new() -> BakeryResult<Self> {
        let cache = std::env::var_os("RUGIX_CACHE_DIR")
            .map(PathBuf::from)
            .ok_or_else(|| whatever!("the rule has no cache directory"))?
            .join("sources");
        fs::create_dir_all(&cache).whatever("unable to create source cache")?;
        let client = Client::builder()
            // Some servers declare compressed tarballs as encoded responses.
            .no_gzip()
            .no_deflate()
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(60 * 60))
            .build()
            .whatever("unable to create HTTP client")?;
        Ok(Self { client, cache })
    }

    /// Request a document. Returns `None` if it does not exist.
    pub fn get(&self, url: &Url) -> BakeryResult<Option<Vec<u8>>> {
        self.retry(url, |response| {
            Ok(response
                .bytes()
                .whatever("unable to read HTTP response")?
                .to_vec())
        })
    }

    /// Place a verified file at the destination and return its size.
    pub fn fetch(&self, file: &RemoteFile, destination: &Path) -> BakeryResult<u64> {
        let cached = self.cache.join(&file.sha256);
        if !cached.exists() {
            let download = self
                .retry(&file.url, |mut response| {
                    let mut download = tempfile::NamedTempFile::new_in(&self.cache)
                        .whatever("unable to create source download")?;
                    response
                        .copy_to(&mut download)
                        .whatever("unable to download source file")?;
                    Ok(download)
                })?
                .ok_or_else(|| whatever!("source file {} does not exist", file.url))?;
            let digest = hex::encode(super::super::file_digest(download.path())?);
            if digest != file.sha256 {
                bail!(
                    "source file {} has SHA-256 digest {digest} instead of {}",
                    file.url,
                    file.sha256
                );
            }
            download
                .persist(&cached)
                .whatever("unable to cache source file")?;
        }
        let mut source = File::open(&cached).whatever("unable to open cached source file")?;
        let mut target = File::create(destination).whatever("unable to create source file")?;
        std::io::copy(&mut source, &mut target).whatever("unable to copy source file")
    }

    /// Repeat a request until it succeeds or the document turns out to be missing.
    fn retry<T>(
        &self,
        url: &Url,
        read: impl Fn(Response) -> BakeryResult<T>,
    ) -> BakeryResult<Option<T>> {
        let mut attempt = 1;
        loop {
            let result = match self.client.get(url.clone()).send() {
                Ok(response) if response.status() == StatusCode::NOT_FOUND => return Ok(None),
                Ok(response) if response.status().is_success() => read(response),
                Ok(response) => Err(whatever!("server responded with {}", response.status())),
                Err(error) => Err(error).whatever("unable to send HTTP request"),
            };
            match result {
                Ok(value) => return Ok(Some(value)),
                Err(error) if attempt == ATTEMPTS => {
                    return Err(error).whatever_with(|_| format!("unable to download {url}"));
                }
                Err(error) => {
                    tracing::warn!(%url, attempt, ?error, "download failed, retrying");
                    std::thread::sleep(Duration::from_secs(1 << attempt));
                    attempt += 1;
                }
            }
        }
    }
}
