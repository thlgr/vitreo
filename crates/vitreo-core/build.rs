use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn walk(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk(&entry.path(), files)?;
        } else if kind.is_file() {
            files.push(entry.path());
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-env-changed=VITREO_ASSET_DIR");
    if env::var_os("CARGO_FEATURE_EMBED_ASSETS").is_none() {
        return Ok(());
    }
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let directory = env::var_os("VITREO_ASSET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let local = root.join("assets");
            if local.exists() { local } else { root.join("../..").join("assets") }
        });
    let prefix = directory
        .file_name()
        .expect("asset directory needs a name")
        .to_string_lossy()
        .into_owned();
    let directory = fs::canonicalize(directory)?;
    println!("cargo:rerun-if-changed={}", directory.display());
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut files = Vec::new();
    walk(&directory, &mut files)?;
    files.sort_by_key(|path| {
        path.strip_prefix(&directory)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
    });
    let mut generated = String::from("static FILES: &[(&str, &[u8])] = &[\n");
    for path in &files {
        let name = format!(
            "{prefix}/{}",
            path.strip_prefix(&directory)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        );
        generated.push_str(&format!(
            "({name:?}, include_bytes!({:?})),\n",
            path.to_str().unwrap()
        ));
    }
    generated.push_str("];\n");
    fs::write(output.join("vitreo_assets.rs"), generated)?;
    Ok(())
}
