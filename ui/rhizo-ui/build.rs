//! Bakes the build version in: see `rhizo-build-info`. Refuses pictures whose
//! licence nobody registered: a picture in the page is a picture we distribute.
use std::path::Path;

fn main() {
    rhizo_build_info::emit();
    let registry = "../../docs/licensing/assets.json";
    println!("cargo::rerun-if-changed={registry}");
    let text = std::fs::read_to_string(registry).expect("the registry of assets is missing");
    let all: serde_json::Value = serde_json::from_str(&text).expect("the registry is not JSON");
    for folder in ["plants", "src-tauri/icons"] {
        println!("cargo::rerun-if-changed={folder}");
        for file in std::fs::read_dir(folder).expect("a folder of pictures is missing") {
            let name = file.expect("unreadable folder").file_name();
            let path = Path::new("ui/rhizo-ui").join(folder).join(name);
            let path = path.to_string_lossy().replace('\\', "/");
            let entry = all["assets"].as_array().and_then(|list| {
                list.iter()
                    .find(|a| a["path"].as_str() == Some(path.as_str()))
            });
            let usable = entry.is_some_and(|a| {
                a["distribution"] == "product" && a["verification"]["status"] == "verified"
            });
            assert!(
                usable,
                "{path} is not registered as usable, see docs/licensing/README.md"
            );
        }
    }
}
