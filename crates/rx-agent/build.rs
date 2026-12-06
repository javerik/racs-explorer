//! Embeds the scripting documentation, which MCP clients can read as resources.

use std::path::{Path, PathBuf};
use std::{env, fs, io};

fn main() -> io::Result<()> {
    let docs = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../docs/scripting");
    println!("cargo::rerun-if-changed={}", docs.display());
    let mut files: Vec<PathBuf> = ["api.json", "guide.md", "hooks.md"]
        .map(|name| docs.join(name))
        .into_iter()
        .filter(|path| path.exists())
        .collect();
    for entry in fs::read_dir(docs.join("examples"))? {
        files.push(entry?.path());
    }
    files.sort();

    let mut code = String::from("&[\n");
    for path in files {
        let name = path.strip_prefix(&docs).unwrap().to_str().unwrap();
        let name = name.replace('\\', "/");
        code += &format!("({name:?}, include_str!({path:?})),\n");
    }
    code += "]";
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("docs.rs");
    fs::write(out, code)
}
