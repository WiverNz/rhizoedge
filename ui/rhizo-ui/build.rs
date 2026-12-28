//! Bakes the build version in: see `rhizo-build-info`. Refuses pictures whose
//! licence nobody registered: a picture in the page is a picture we distribute.
use std::path::Path;

fn main() {
    rhizo_build_info::emit();
    catalogs();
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

/// The four embedded catalogs (MOD-09): each language's own file plus every
/// feature file under `src/locales/features/` and every feature directory's
/// `src/features/<name>/messages.json`, which hold one key in all four
/// languages side by side. Written to `OUT_DIR/locales/<code>.json`. Refuses a
/// key that two files define, a feature key without all four languages, and a
/// translation whose `{}` placeholders differ from the English one.
fn catalogs() {
    use std::collections::BTreeMap;
    const CODES: [&str; 4] = ["en", "ru", "de", "es"];
    let dir = Path::new("src/locales");
    println!("cargo::rerun-if-changed={}", dir.display());
    let read = |path: &Path| -> BTreeMap<String, serde_json::Value> {
        let text =
            std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let map: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        // A key written twice would silently replace the first text.
        let lines = text.lines().filter(|l| l.starts_with("  \"")).count();
        assert_eq!(lines, map.len(), "{} repeats a key", path.display());
        map
    };
    let mut out: BTreeMap<&str, serde_json::Map<String, serde_json::Value>> = CODES
        .iter()
        .map(|c| {
            let file = dir.join(format!("{c}.json"));
            println!("cargo::rerun-if-changed={}", file.display());
            (*c, read(&file).into_iter().collect())
        })
        .collect();
    let mut features: Vec<_> = std::fs::read_dir(dir.join("features"))
        .expect("src/locales/features is missing")
        .map(|e| e.expect("unreadable folder").path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    // A feature directory's own messages (MOD-15): `src/features/<name>/messages.json`.
    let owned = Path::new("src/features");
    println!("cargo::rerun-if-changed={}", owned.display());
    for e in std::fs::read_dir(owned).expect("src/features is missing") {
        let file = e.expect("unreadable folder").path().join("messages.json");
        if file.is_file() {
            features.push(file);
        }
    }
    features.sort();
    for file in features {
        println!("cargo::rerun-if-changed={}", file.display());
        for (key, words) in read(&file) {
            let place = |s: &str| s.matches("{}").count();
            let english = words["en"].as_str().unwrap_or_default();
            for code in CODES {
                let Some(text) = words[code].as_str().filter(|t| !t.is_empty()) else {
                    panic!("{}: {key} has no {code} text", file.display());
                };
                assert_eq!(
                    place(text),
                    place(english),
                    "{}: {key} in {code} has other placeholders than in en",
                    file.display()
                );
                let catalog = out.get_mut(code).expect("a known language");
                assert!(
                    catalog
                        .insert(key.clone(), serde_json::Value::String(text.into()))
                        .is_none(),
                    "{}: {key} is defined twice",
                    file.display()
                );
            }
        }
    }
    let target = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("locales");
    std::fs::create_dir_all(&target).expect("OUT_DIR is not writable");
    for (code, catalog) in out {
        let text = serde_json::to_string(&catalog).expect("a catalog encodes");
        std::fs::write(target.join(format!("{code}.json")), text).expect("OUT_DIR is not writable");
    }
}
