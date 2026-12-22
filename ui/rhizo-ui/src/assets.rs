//! Pictures and fonts of others: who made them and what allows their use.
//! One list for the whole project, `docs/licensing/assets.json`. `build.rs`
//! refuses to build with a picture that is not in it.
use std::collections::BTreeMap;

const REGISTRY: &str = include_str!("../../../docs/licensing/assets.json");

#[derive(serde::Deserialize, Default)]
pub struct Registry {
    pub licenses: BTreeMap<String, License>,
    pub assets: Vec<Asset>,
}

#[derive(serde::Deserialize)]
pub struct License {
    pub name: String,
    pub url: String,
}

#[derive(serde::Deserialize, PartialEq)]
pub struct Asset {
    pub id: String,
    pub kind: String,
    pub origin: String,
    pub distribution: String,
    pub license: String,
    pub author: String,
    pub title: Option<String>,
    pub species: Option<String>,
    pub preset_id: Option<String>,
    pub source_url: Option<String>,
    pub attribution: Option<String>,
    pub modifications: Option<String>,
    #[serde(default)]
    pub bench_types: Vec<String>,
}

impl Asset {
    /// A share-alike work passes its licence on to a drawing that adapts it.
    pub fn shared(&self) -> bool {
        self.attribution
            .as_deref()
            .is_some_and(|a| a.contains("available under"))
    }
}

pub fn registry() -> &'static Registry {
    static ALL: std::sync::LazyLock<Registry> =
        std::sync::LazyLock::new(|| serde_json::from_str(REGISTRY).unwrap_or_default());
    &ALL
}

/// The photo of a species.
pub fn photo(preset: &str) -> Option<&'static Asset> {
    let mut all = registry().assets.iter();
    all.find(|a| a.kind == "plant_photo" && a.preset_id.as_deref() == Some(preset))
}

/// The board file of somebody else that the drawing of a part follows.
pub fn board(kind: &str) -> Option<&'static Asset> {
    let mut all = registry().assets.iter();
    all.find(|a| a.bench_types.iter().any(|t| t == kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_asset_shown_has_a_source_an_author_and_a_licence() {
        let all = registry();
        assert!(all.assets.len() > 30, "the registry could not be read");
        for a in all.assets.iter().filter(|a| a.origin == "third_party") {
            let license = all.licenses.get(&a.license);
            assert!(
                license.is_some_and(|l| l.url.starts_with("https://")),
                "{}",
                a.id
            );
            assert!(!a.author.is_empty() && a.title.is_some(), "{}", a.id);
            let source = a.source_url.as_deref().unwrap_or_default();
            assert!(source.starts_with("https://"), "{}", a.id);
        }
    }

    #[test]
    fn a_photo_belongs_to_a_species_and_a_share_alike_drawing_says_so() {
        assert!(photo("aloe-vera").is_some());
        assert!(photo("my-own-plant").is_none());
        assert!(board("permaProtoFull").is_some_and(Asset::shared));
        assert!(board("sht45").is_some_and(|a| !a.shared()));
        assert!(board("esp").is_none());
    }
}
