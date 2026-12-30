//! A member built with `#[listener(packets = ...)]` carries the selected client
//! packet ids in a custom section. Older guests and unfiltered listeners omit
//! it. Read it once without changing the published subscription wire format.
use std::sync::Arc;
use wasmparser::{Parser, Payload};

const SECTION: &str = "horizon.client_packet_body";

pub(super) fn selection(module: &[u8]) -> Result<Option<Arc<[String]>>, String> {
    let mut selected = None;
    for payload in Parser::new(0).parse_all(module) {
        let Payload::CustomSection(section) = payload.map_err(|e| e.to_string())? else {
            continue;
        };
        if section.name() != SECTION {
            continue;
        }
        if selected.is_some() {
            return Err(format!("duplicate {SECTION} section"));
        }
        // Bound guest-controlled metadata before allocating a string for each id.
        // All clientbound play packet names together occupy less than 8 KiB.
        if section.data().len() > 64 * 1024 {
            return Err(format!("{SECTION} section exceeds 64 KiB"));
        }
        let Some((&1, bytes)) = section.data().split_first() else {
            return Err(format!("unsupported {SECTION} section version"));
        };
        if !bytes.is_empty() && !bytes.ends_with(&[0]) {
            return Err(format!("truncated {SECTION} packet id"));
        }
        let names = std::str::from_utf8(bytes).map_err(|e| format!("{SECTION}: {e}"))?;
        selected = Some(names.split_terminator('\0').map(String::from).collect());
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_guests_hear_all_packets_while_an_empty_list_selects_none() {
        let old = wat::parse_str("(module)").unwrap();
        let empty =
            wat::parse_str(r#"(module (@custom "horizon.client_packet_body" "\01"))"#).unwrap();
        assert!(selection(&old).unwrap().is_none());
        assert!(selection(&empty).unwrap().unwrap().is_empty());
    }

    #[test]
    fn a_broken_selection_cannot_fall_back_to_every_packet() {
        for body in [
            r#"(@custom "horizon.client_packet_body" "\02")"#,
            r#"(@custom "horizon.client_packet_body" "\01ping")"#,
            r#"(@custom "horizon.client_packet_body" "\01\ff\00")"#,
            r#"(@custom "horizon.client_packet_body" "\01") (@custom "horizon.client_packet_body" "\01")"#,
        ] {
            let module = wat::parse_str(format!("(module {body})")).unwrap();
            assert!(selection(&module).is_err(), "{body}");
        }
    }
}
