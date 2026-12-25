//! Embeds the page of `sai serve`, which `npm run build` puts into web/dist.

use std::fmt::Write as _;
use std::fs;
use std::io::{Result, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::GzEncoder;

const WITHOUT_PAGE: &str = "<!doctype html><title>sai</title><p>This sai was built without its page. \
                            Run <code>npm ci --ignore-scripts && npm run build</code> in the folder web and build sai again.</p>\n";

fn main() -> Result<()> {
    let dist = Path::new("web/dist");
    // Cargo runs this script each time when the path does not exist, so it watches the folder above until then.
    println!("cargo:rerun-if-changed={}", if dist.exists() { "web/dist" } else { "web" });
    println!("cargo:rerun-if-changed=build.rs");

    let mut files = Vec::new();
    if let Ok(page) = dist.join("index.html").metadata() {
        list(dist, &mut files)?;
        files.sort();

        println!("cargo:rerun-if-changed=web/src");
        let (mut sources, built) = (Vec::new(), page.modified()?);
        list(Path::new("web/src"), &mut sources)?;
        if sources.iter().any(|source| source.metadata().and_then(|source| source.modified()).is_ok_and(|changed| changed > built)) {
            println!("cargo:warning=The page in web/dist is older than its sources. Run npm run build in the folder web.");
        }
    }

    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let mut table = String::from("const FILES: &[File] = &[\n");
    let mut add = |number: usize, path: &str, kind: &str, content: &[u8]| -> Result<()> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(content)?;
        let name = out.join(format!("{number}.gz"));
        fs::write(&name, encoder.finish()?)?;
        let _ = writeln!(table, "    File {{ path: {path:?}, kind: {kind:?}, content: include_bytes!({name:?}) }},");
        Ok(())
    };
    if files.is_empty() {
        add(0, "/", kind("index.html"), WITHOUT_PAGE.as_bytes())?;
    }
    for (number, file) in files.iter().enumerate() {
        let path = file.strip_prefix(dist).expect("it is in this folder").to_string_lossy();
        let address = if path == "index.html" { "/".to_string() } else { format!("/{path}") };
        add(number, &address, kind(&path), &fs::read(file)?)?;
    }
    fs::write(out.join("page.rs"), table + "];\n")
}

fn list(folder: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() { list(&path, files)? } else { files.push(path) }
    }
    Ok(())
}

fn kind(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        _ => panic!("The type of web/dist/{path} is not known. Add it to build.rs."),
    }
}
