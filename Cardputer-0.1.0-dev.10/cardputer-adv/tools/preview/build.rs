//! Versió del firmware del Cardputer per a les captures.
fn main() {
    let manifest = "../../Cargo.toml";
    println!("cargo:rerun-if-changed={manifest}");
    let text = std::fs::read_to_string(manifest).expect("Cargo.toml del Cardputer");
    let version = text.lines().find_map(|line| line.strip_prefix("version = \""))
        .and_then(|rest| rest.strip_suffix('"')).expect("versió");
    println!("cargo:rustc-env=GUAITAMESH_VERSION={version}");
}
