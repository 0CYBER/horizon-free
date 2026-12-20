//! Packet payload oracle companion for tools/test_world_options_parity.py,
//! plus its World Options port cases: `tryParsePort` (`lan::valid_port` /
//! `lan::port_error` over the real bind probe) and the toggle reset
//! (`lan::desired_port_value` applied as `update_port_controls` applies it).
//! HELD/FREE ports are this process's own listener and just-freed port, so
//! the concrete numbers differ per side and the output names them by role.
use horizon_client::lan::{
    available_port, desired_port_value, port_available, port_error, valid_port,
};
use horizon_client::ui::EditBox;
use horizon_protocol::{buf::Reader, packets::play::*};
use std::{error::Error, fmt::Write, net::TcpListener};

struct Ports {
    held: u16,
    free: u16,
    _listener: TcpListener,
}

fn make_ports() -> Ports {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let held = listener.local_addr().unwrap().port();
    let free = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    Ports {
        held,
        free,
        _listener: listener,
    }
}

fn resolve(spec: &str, ports: &Ports) -> String {
    match spec {
        "HELD" => ports.held.to_string(),
        "FREE" => ports.free.to_string(),
        "EMPTY" => String::new(),
        "BLANK" => " ".to_string(),
        other => other.to_string(),
    }
}

fn initial_port(spec: &str, ports: &Ports) -> u16 {
    match spec {
        "HELD" => ports.held,
        "FREE" => ports.free,
        _ => 0,
    }
}

/// The parse outcome in the harness's role tokens, identical on both sides.
fn parse_tokens(value: &str, initial: u16, ports: &Ports) -> (String, String) {
    let parsed = valid_port(value, initial, port_available, available_port);
    let error = if parsed.is_some() {
        "-".to_string()
    } else {
        match port_error(value, port_available) {
            Some("lanServer.port.invalid") => "invalid".to_string(),
            Some("lanServer.port.unavailable") => "unavailable".to_string(),
            Some(other) => other.to_string(),
            None => "?".to_string(),
        }
    };
    let token = match parsed {
        None => "-".to_string(),
        Some(p) if value.trim().is_empty() => {
            if p >= 1024 && port_available(p) {
                "FRESH".to_string()
            } else {
                format!("parsed:{p}")
            }
        }
        Some(p) if p == ports.held && initial == ports.held => "PUBLISHED".to_string(),
        Some(p) if p == ports.free => "FREE".to_string(),
        Some(p) if p == ports.held => "HELD".to_string(),
        Some(p) => format!("parsed:{p}"),
    };
    (token, error)
}

fn value_token(value: &str, ports: &Ports) -> String {
    if value.is_empty() {
        "EMPTY".to_string()
    } else if value == ports.held.to_string() {
        "HELD".to_string()
    } else if value == ports.free.to_string() {
        "FREE".to_string()
    } else {
        value.to_string()
    }
}

pub fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = crate::args().collect();
    let mut output = String::new();
    let mut held_ports: Option<Ports> = None;
    for line in std::fs::read_to_string(&args[1])?.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[0] {
            "parse" => {
                let ports = held_ports.get_or_insert_with(make_ports);
                let initial = initial_port(fields[2], ports);
                let (token, error) = parse_tokens(&resolve(fields[1], ports), initial, ports);
                writeln!(output, "parse p={token} e={error}")?;
            }
            "toggle" => {
                let ports = held_ports.get_or_insert_with(make_ports);
                let opened_lan = fields[1] == "1";
                let initial = initial_port(fields[2], ports);
                let mut port = EditBox::new(0.0, 0.0, 150.0, 20.0);
                if opened_lan {
                    port.set_value(&initial.to_string());
                }
                port.editable = opened_lan;
                port.focused = false;
                let state = |port: &EditBox| {
                    let (token, error) = parse_tokens(&port.value, initial, ports);
                    format!(
                        "v={},e={},f={},p={},err={}",
                        value_token(&port.value, ports),
                        port.editable as u8,
                        port.focused as u8,
                        token,
                        error
                    )
                };
                let mut states = vec![state(&port)];
                for step in fields[3].split(',') {
                    match step {
                        "on" | "off" => {
                            let lan = step == "on";
                            // The reset `update_port_controls` applies when the
                            // box's editability flips with the toggle.
                            if port.editable != lan {
                                let desired = desired_port_value(lan, opened_lan, initial);
                                if port.value != desired {
                                    port.set_value(&desired);
                                }
                                port.editable = lan;
                                if !lan {
                                    port.focused = false;
                                }
                            }
                        }
                        "focus" => port.focused = true,
                        other => {
                            let value = other.strip_prefix("edit:").unwrap_or(other);
                            port.set_value(&resolve(value, ports));
                        }
                    }
                    states.push(state(&port));
                }
                writeln!(output, "toggle {} {}", fields[1], states.join(";"))?;
            }
            "difficulty" | "lock" | "set" | "values" => {
                let entries = if fields.len() == 3 {
                    vec![GameRuleEntry {
                        name: format!("minecraft:{}", fields[1]),
                        value: fields[2].into(),
                    }]
                } else {
                    vec![]
                };
                let bytes = match fields[0] {
                    "difficulty" => Serverbound::ChangeDifficulty(ChangeDifficultyRequest {
                        difficulty: fields[1].parse()?,
                    })
                    .encode(),
                    "lock" => Serverbound::LockDifficulty(LockDifficulty {
                        locked: fields[1].parse()?,
                    })
                    .encode(),
                    "set" => Serverbound::SetGameRule(SetGameRule {
                        entries: entries
                            .into_iter()
                            .map(|e| SetGameRuleEntry {
                                name: e.name,
                                value: e.value,
                            })
                            .collect(),
                    })
                    .encode(),
                    _ => Clientbound::GameRuleValues(GameRuleValues { entries }).encode(),
                };
                let mut reader = Reader::new(&bytes);
                reader.varint()?;
                for byte in reader.rest() {
                    write!(output, "{byte:02x}")?;
                }
                output.push('\n');
            }
            _ => return Err("unknown case".into()),
        }
    }
    std::fs::write(&args[2], output)?;
    Ok(())
}
