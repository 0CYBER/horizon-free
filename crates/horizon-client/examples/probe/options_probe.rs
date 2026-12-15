#![forbid(unsafe_code)]
//! Loads and saves option files like `Options.load`/`save`, for the
//! differential harness (tools/test_options_parity.py).
use horizon_client::{
    Result, keybinds, lang,
    options_file::{OptionsFile, V},
    options_ui::Opt,
    settings::Settings,
};
use std::{fs, io::Write};

pub fn main() -> Result<()> {
    let args: Vec<_> = crate::args().skip(1).collect();
    let mut names: Vec<_> = fs::read_dir(&args[0])?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    names.sort();
    let mut out = fs::File::create(&args[1])?;
    let root = std::path::PathBuf::from(&args[0]).join("..");
    lang::set(lang::Language::load(&[&root], lang::DEFAULT));
    let mut first = true;
    for path in names {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == "percent.txt" {
            // One stored double per line: the whole percent in Horizon's
            // PanoramaSpeed label for it (the shared percent helper), as the
            // percent after the label's ": " separator.
            writeln!(out, "== percent.txt")?;
            let bytes = fs::read(&path)?;
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines() {
                let value = line.trim();
                if !value.is_empty() {
                    let mut settings = Settings::default();
                    settings.file.set(
                        "panoramaScrollSpeed",
                        V::Double(value.parse().expect("percent case double")),
                    );
                    let label = Opt::PanoramaSpeed.label(&settings).plain();
                    let percent = label
                        .rsplit(": ")
                        .next()
                        .and_then(|p| p.strip_suffix('%'))
                        .unwrap_or_else(|| panic!("no percent in label {label:?}"));
                    writeln!(out, "{value} {percent}")?;
                }
            }
            continue;
        }
        let mut file = if name == "absent.txt" {
            OptionsFile::default()
        } else {
            OptionsFile::parse(&String::from_utf8_lossy(&fs::read(&path)?))
        };
        // Horizon extends the slider to 64; vanilla rejects 33..64 to its default.
        // Compare that deliberate extension as vanilla would serialize it.
        if file.int("renderDistance") > 32 {
            file.set("renderDistance", V::Int(12));
        }
        write!(out, "== {name}\n{}", file.serialize())?;
        if name.starts_with("captions-") {
            let settings = Settings::from_file(file);
            for opt in [
                Opt::WheelSensitivity,
                Opt::ChunkFade,
                Opt::ChatDelay,
                Opt::NotificationDisplayTime,
            ] {
                writeln!(out, "{}", opt.label(&settings).plain())?;
            }
        }
        if first {
            first = false;
            writeln!(out, "== keys")?;
            for (name, key, category) in keybinds::MAPPINGS {
                writeln!(out, "{name} {key} {category} {}", keybinds::is_toggle(name))?;
            }
        }
    }
    Ok(())
}
