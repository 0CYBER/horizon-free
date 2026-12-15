//! JSON stack decode/encode transport for tools/test_item_json_parity.py.
use horizon_items::item_json::{item_from_json, item_to_json};

fn main() -> std::io::Result<()> {
    for input in std::io::stdin().lines() {
        match item_from_json(&input?) {
            Ok(stack) => println!("{}", item_to_json(stack.as_ref()).unwrap()),
            Err(_) => println!("null"),
        }
    }
    Ok(())
}
