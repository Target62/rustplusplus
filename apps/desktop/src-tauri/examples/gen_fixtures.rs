//! Writes `apps/desktop/src/lib/__fixtures__/*.json` from the real `csl-contracts` types.
//! Run with `pnpm fixtures` (or `cargo run --example gen_fixtures`).

#[path = "../fixtures/samples.rs"]
mod samples;

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../src/lib/__fixtures__");
    std::fs::create_dir_all(&dir)?;
    for (name, value) in samples::all() {
        let path = dir.join(format!("{name}.json"));
        let mut text = serde_json::to_string_pretty(&value)?;
        text.push('\n');
        std::fs::write(&path, text)?;
        println!("wrote {}", path.display());
    }
    Ok(())
}
