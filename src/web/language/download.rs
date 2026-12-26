use std::env::consts::{ARCH, OS};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use aws_lc_rs::digest::{self, Algorithm, SHA256, SHA512};
use base64::prelude::{BASE64_STANDARD, Engine};
use flate2::read::MultiGzDecoder;
use reqwest::{Client, Response};
use serde_json::Value;
use tar::{Archive, EntryType};
use zip::ZipArchive;

use crate::http;

/// How long a server can send nothing.
const MAX_SILENCE: Duration = Duration::from_secs(30);
/// More than any of these programs needs.
const MAX_SIZE: u64 = 1 << 30;

/// Where the official program of a language server comes from. In these texts, `{system}` and `{version}` stand for what they name.
pub struct Download {
    pub source: Source,
    pub file: &'static str,
    /// What the source calls each system and processor. The others have no program.
    pub systems: &'static [(&'static str, &'static str, &'static str)],
    /// Its place below the only folder at the top of the archive.
    pub program: &'static str,
}

pub enum Source {
    /// The releases of a repository.
    GitHub(&'static str),
    /// A package of the npm registry.
    Npm(&'static str),
}

/// The latest version of a program for this system.
pub struct Release {
    pub version: String,
    address: String,
    algorithm: &'static Algorithm,
    checksum: Vec<u8>,
}

/// Nothing comes over a connection that others can change, also after a redirect.
static CLIENT: LazyLock<Client> = LazyLock::new(|| {
    // The checksum is that of the file as it is, so nothing may be unpacked on the way.
    http::build(|builder| builder.https_only(test_server().is_none()).no_gzip().read_timeout(MAX_SILENCE))
});

/// In debug builds, a server of a test can take the place of the real ones.
fn test_server() -> Option<String> {
    if cfg!(debug_assertions) { std::env::var("SAI_TEST_DOWNLOADS").ok() } else { None }
}

fn address(host: &str, path: &str) -> String {
    format!("{}/{path}", test_server().unwrap_or_else(|| format!("https://{host}")))
}

async fn get(address: &str) -> Result<Response> {
    let response = CLIENT.get(address).send().await.map_err(|error| anyhow!(http::describe(&error)))?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let server = response.url().host_str().unwrap_or_default().to_string();
    let body = response.text().await.unwrap_or_default();
    bail!("{server}: {}", http::error_text(Some(status.as_u16()), &body, 300))
}

impl Download {
    fn system(&self) -> Option<&'static str> {
        self.systems.iter().find(|(system, processor, _)| (*system, *processor) == (OS, ARCH)).map(|(_, _, name)| *name)
    }

    pub fn is_for_this_system(&self) -> bool {
        self.system().is_some()
    }

    /// Asks for the latest version. All addresses are made here, so no answer can lead to another place.
    pub async fn latest(&self) -> Result<Release> {
        let system = self.system().context("There is no download for this system.")?;
        let question = match self.source {
            Source::GitHub(repository) => address("api.github.com", &format!("repos/{repository}/releases/latest")),
            Source::Npm(package) => address("registry.npmjs.org", &format!("{}/latest", package.replace("{system}", system))),
        };
        let answer = get(&question).await?.json().await.map_err(|error| anyhow!(http::describe(&error)))?;
        self.read(&answer, system)
    }

    fn read(&self, answer: &Value, system: &str) -> Result<Release> {
        let name = if matches!(self.source, Source::GitHub(_)) { "tag_name" } else { "version" };
        // It gets a part of an address and the name of a folder.
        let is_allowed = |c: char| c.is_ascii_alphanumeric() || ".-+".contains(c);
        let is_plain = |version: &&str| version.starts_with(char::is_alphanumeric) && version.chars().all(is_allowed);
        let version = answer[name].as_str().filter(is_plain).context("The answer about the latest version has none.")?;
        let file = self.file.replace("{system}", system).replace("{version}", version);

        let (address, algorithm, checksum) = match self.source {
            Source::GitHub(repository) => {
                let asset = answer["assets"].as_array().into_iter().flatten().find(|asset| asset["name"] == file.as_str());
                let asset = asset.with_context(|| format!("The release {version} has no {file}."))?;
                let checksum = asset["digest"].as_str().and_then(|digest| read_hex(digest.strip_prefix("sha256:")?));
                (address("github.com", &format!("{repository}/releases/download/{version}/{file}")), &SHA256, checksum)
            }
            Source::Npm(package) => {
                let checksums = answer["dist"]["integrity"].as_str().unwrap_or_default().split_whitespace();
                let checksum =
                    checksums.filter_map(|checksum| checksum.strip_prefix("sha512-")).find_map(|text| BASE64_STANDARD.decode(text).ok());
                (address("registry.npmjs.org", &format!("{}/-/{file}", package.replace("{system}", system))), &SHA512, checksum)
            }
        };
        let checksum = checksum.filter(|checksum| checksum.len() == algorithm.output_len());
        let checksum = checksum.with_context(|| format!("There is no checksum for {file}, so it was not downloaded."))?;
        Ok(Release { version: version.into(), address, algorithm, checksum })
    }

    /// Unpacks what `Release::save` has checked into an empty folder.
    pub fn unpack(&self, archive: File, folder: &Path) -> Result<()> {
        match self.file {
            file if file.ends_with(".zip") => unpack_zip(archive, folder),
            file if file.ends_with(".tar.gz") || file.ends_with(".tgz") => unpack_tar(archive, folder),
            // Only the program.
            _ => write(folder, Path::new(self.program), true, &mut MultiGzDecoder::new(archive)),
        }
    }
}

fn read_hex(text: &str) -> Option<Vec<u8>> {
    text.as_bytes().chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
}

fn unpack_zip(archive: File, folder: &Path) -> Result<()> {
    let mut archive = ZipArchive::new(archive)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let path = entry.name()?.into_owned();
        ensure!(!entry.is_symlink(), "{path} in the archive is not a file.");
        if !entry.is_dir() {
            let can_run = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0);
            write(folder, below_top(Path::new(&path))?, can_run, &mut entry)?;
        }
    }
    Ok(())
}

fn unpack_tar(archive: File, folder: &Path) -> Result<()> {
    for entry in Archive::new(MultiGzDecoder::new(archive)).entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        match entry.header().entry_type() {
            EntryType::Directory | EntryType::XGlobalHeader => {}
            EntryType::Regular => {
                let can_run = entry.header().mode()? & 0o111 != 0;
                write(folder, below_top(&path)?, can_run, &mut entry)?;
            }
            _ => bail!("{} in the archive is not a file.", path.display()),
        }
    }
    Ok(())
}

/// The path of a file without the folder at the top. One that could lead out of the archive is an error.
fn below_top(path: &Path) -> Result<&Path> {
    let mut parts = path.components();
    let is_inside = path.components().all(|part| matches!(part, Component::Normal(_)));
    parts.next();
    let path = Some(parts.as_path()).filter(|rest| is_inside && !rest.as_os_str().is_empty());
    path.context("The archive has a file at a place that is not allowed.")
}

/// The folder has no links, because none is ever unpacked, so the file cannot be anywhere else.
fn write(folder: &Path, path: &Path, can_run: bool, content: &mut impl Read) -> Result<()> {
    let place = folder.join(path);
    let mut write = || {
        place.parent().map_or(Ok(()), fs::create_dir_all)?;
        let mode = if can_run { 0o755 } else { 0o644 };
        io::copy(content, &mut File::options().write(true).create_new(true).mode(mode).open(&place)?)
    };
    write().map(drop).with_context(|| format!("Cannot unpack {}", path.display()))
}

impl Release {
    /// Downloads the archive. An error means that the file cannot be used. `tell` gets how much has arrived, and of how much.
    pub async fn save(&self, file: &mut File, tell: impl Fn(u64, Option<u64>)) -> Result<()> {
        let mut response = get(&self.address).await?;
        let size = response.content_length();
        let (mut digest, mut done) = (digest::Context::new(self.algorithm), 0);
        while let Some(part) = response.chunk().await.map_err(|error| anyhow!(http::describe(&error)))? {
            done += part.len() as u64;
            ensure!(done <= MAX_SIZE, "The download is larger than 1 GB.");
            digest.update(&part);
            file.write_all(&part).context("Cannot save the download")?;
            tell(done, size);
        }
        ensure!(digest.finish().as_ref() == self.checksum, "The checksum of the download is wrong, so it was not installed.");
        Ok(())
    }
}
