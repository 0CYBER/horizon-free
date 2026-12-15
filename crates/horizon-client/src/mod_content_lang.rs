use std::collections::{BTreeMap, HashMap};

pub(super) fn for_mods(mods: &[&super::ContentMod]) -> BTreeMap<String, String> {
    english_names(mods.iter().map(|m| &m.content))
}

trait EnglishFiles {
    fn namespaces(&self) -> &[String];
    fn read(&self, path: &str) -> Option<Vec<u8>>;
}

impl EnglishFiles for horizon_mod_package::content::Content {
    fn namespaces(&self) -> &[String] {
        &self.namespaces
    }
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.file(path).ok()
    }
}

fn english_names<'a>(
    sources: impl IntoIterator<Item = &'a (impl EnglishFiles + 'a)>,
) -> BTreeMap<String, String> {
    let mut names = HashMap::new();
    for source in sources {
        for ns in source.namespaces() {
            if let Some(bytes) = source.read(&format!("assets/{ns}/lang/en_us.json")) {
                horizon_client_core::lang::read_lang_file(&bytes, &mut names);
            }
        }
    }
    names.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pack_over_a_mods_english_wins_in_the_plans_names() {
        struct MapSource {
            ns: String,
            files: BTreeMap<String, Vec<u8>>,
        }
        impl EnglishFiles for MapSource {
            fn read(&self, path: &str) -> Option<Vec<u8>> {
                self.files.get(path).cloned()
            }
            fn namespaces(&self) -> &[String] {
                std::slice::from_ref(&self.ns)
            }
        }
        let mod_source = MapSource {
            ns: "ruby".into(),
            files: BTreeMap::from([(
                "assets/ruby/lang/en_us.json".into(),
                b"// mod lang\n{\"item.ruby.gem\": \"Mod Gem %d\", \"item.ruby.tier\": 3}".to_vec(),
            )]),
        };
        let pack_source = MapSource {
            ns: "aaa".into(),
            files: BTreeMap::from([(
                "assets/aaa/lang/en_us.json".into(),
                b"# pack override\n{\"item.ruby.gem\": \"Pack Gem %d\"}".to_vec(),
            )]),
        };
        let names = english_names([&mod_source, &pack_source]);
        assert_eq!(
            names.get("item.ruby.gem").map(String::as_str),
            Some("Pack Gem %s")
        );
        assert_eq!(names.get("item.ruby.tier").map(String::as_str), Some("3"));
    }
}
