//! Sets `RIVULET_BUILD`, the build identifier (see `build_id.rs`), and with
//! the `panel` feature embeds the panel's build output.
//!
//! The files come from `panel/dist` at the workspace root, or from the
//! directory in `RIVULET_PANEL_DIST`. Without the feature nothing is read,
//! so building needs no Node.
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[path = "build_id.rs"]
mod build_id;

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap().to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect(root, &path, out);
        } else {
            let relative = path.strip_prefix(root).unwrap();
            let relative: Vec<_> = relative
                .components()
                .map(|c| c.as_os_str().to_str().expect("panel file names are UTF-8"))
                .collect();
            out.push((relative.join("/"), fs::canonicalize(&path).unwrap()));
        }
    }
}

fn main() {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    println!(
        "cargo::rustc-env=RIVULET_BUILD={}",
        build_id::build_id(&root)
    );
    let platform = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let notices = root.join("tools/licenses/generated");
    println!("cargo::rerun-if-changed={}", notices.display());
    let mut by_text = std::collections::BTreeMap::<_, Vec<String>>::new();
    // The embed tests also build the CLI as a dependency on mobile targets.
    let parts: &[&str] = match platform.as_str() {
        "android" | "ios" => &["common", "mobile", &platform],
        "linux" | "windows" | "macos" => &["common", "desktop", &platform],
        _ => {
            println!("cargo:warning=no license inventory for {platform}");
            &["common", "desktop"]
        }
    };
    for &part in parts {
        let dir = notices.join(part);
        let items: Vec<serde_json::Value> =
            serde_json::from_slice(&fs::read(dir.join(format!("{part}.json"))).unwrap()).unwrap();
        for item in items {
            let field = |name: &str| item[name].as_str().unwrap();
            let mut title = format!(
                "{} {} · {}",
                field("name"),
                field("version"),
                field("license")
            );
            for key in ["copyright", "source"] {
                if !field(key).is_empty() {
                    title.push('\n');
                    title.push_str(field(key));
                }
            }
            by_text
                .entry(field("body").to_owned())
                .or_default()
                .push(title);
        }
    }
    let mut text = String::new();
    for (file, mut titles) in by_text {
        titles.sort();
        titles.dedup();
        let body = parts
            .iter()
            .map(|part| notices.join(part).join(&file))
            .find(|path| path.is_file())
            .expect("license body");
        text.push_str(&titles.join("\n\n"));
        text.push_str("\n\n");
        text.push_str(&fs::read_to_string(body).unwrap());
        text.push('\n');
    }
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("licenses.txt"),
        text,
    )
    .unwrap();
    println!("cargo::rerun-if-env-changed=RIVULET_PANEL_DIST");
    if env::var_os("CARGO_FEATURE_PANEL").is_none() {
        return;
    }
    let dist = env::var_os("RIVULET_PANEL_DIST").map_or_else(
        || Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../panel/dist"),
        PathBuf::from,
    );
    println!("cargo::rerun-if-changed={}", dist.display());
    if !dist.join("index.html").is_file() {
        panic!(
            "the panel feature embeds {}, which has no index.html: build the panel first \
             (in panel/), or point RIVULET_PANEL_DIST at a built panel",
            dist.display()
        );
    }
    let mut files = Vec::new();
    collect(&dist, &dist, &mut files);
    let mut code = String::from("pub(super) static FILES: &[(&str, &[u8])] = &[\n");
    for (name, path) in files {
        code.push_str(&format!(
            "    ({name:?}, include_bytes!({:?})),\n",
            path.display().to_string()
        ));
    }
    code.push_str("];\n");
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("panel_assets.rs");
    fs::write(out, code).unwrap();
}
