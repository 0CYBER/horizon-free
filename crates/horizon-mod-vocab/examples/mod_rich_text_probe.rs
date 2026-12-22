//! Rust side of `tools/test_mod_rich_text_parity.py`: decode each component
//! through a `RichText` datapack field and print its compact encoding.
use mod_vocab::{
    DatapackField, DatapackFieldKind, DatapackRegistryDeclaration, DatapackRegistrySync,
};

fn main() {
    let mut args = std::env::args().skip(1);
    let (inputs, output) = (args.next().expect("inputs"), args.next().expect("output"));
    let registry = DatapackRegistryDeclaration {
        mod_id: "example".into(),
        key: "example:text".into(),
        fields: vec![DatapackField::required(
            "v",
            DatapackFieldKind::RichText { max_len: 1 << 20 },
        )],
        sync: DatapackRegistrySync::ServerOnly,
    };
    let mut out = String::new();
    for line in std::fs::read_to_string(inputs)
        .expect("read inputs")
        .lines()
    {
        let (label, json) = line.split_once('\t').expect("label and component");
        let result = registry
            .decode_entry(&format!(r#"{{"v":{json}}}"#))
            .ok()
            .and_then(|entry| entry.get("v").and_then(|value| value.rich_text_json()));
        out += &format!("{label}\t{}\n", result.as_deref().unwrap_or("ERR"));
    }
    std::fs::write(output, out).expect("write output");
}
