//! Steam's binary KeyValues. Keep original bytes for fields we don't edit,
//! including nested tags and strings that aren't UTF-8. Refuse unknown types,
//! ambiguous keys and incomplete documents instead of rebuilding a library.
use super::{Entry, Problem, Result};
use std::collections::HashSet;

const OBJECT: u8 = 0;
const STRING: u8 = 1;
const INT: u8 = 2;
const END: u8 = 8;

struct Field<'a> {
    kind: u8,
    name: &'a [u8],
    value: &'a [u8],
    raw: &'a [u8],
}

fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (bytes, rest) = input.split_at_checked(n).ok_or(Problem::Format)?;
    *input = rest;
    Ok(bytes)
}

fn string<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = input.iter().position(|b| *b == 0).ok_or(Problem::Format)?;
    Ok(&take(input, len + 1)?[..len])
}

fn fields<'a>(input: &mut &'a [u8], depth: usize) -> Result<Vec<Field<'a>>> {
    if depth > 12 {
        return Err(Problem::Format);
    }
    let mut list = Vec::new();
    let mut keys = HashSet::new();
    loop {
        let start = *input;
        let kind = take(input, 1)?[0];
        if kind == END {
            return Ok(list);
        }
        let name = string(input)?;
        if list.len() >= 16384 || !keys.insert(name.to_ascii_lowercase()) {
            return Err(Problem::Format);
        }
        let value = match kind {
            OBJECT => {
                let from = *input;
                fields(input, depth + 1)?;
                &from[..from.len() - input.len()]
            }
            STRING => string(input)?,
            INT | 3 | 4 | 6 => take(input, 4)?,
            7 => take(input, 8)?,
            _ => return Err(Problem::Format),
        };
        list.push(Field {
            kind,
            name,
            value,
            raw: &start[..start.len() - input.len()],
        });
    }
}

fn object(mut input: &[u8]) -> Result<Vec<Field<'_>>> {
    let list = fields(&mut input, 0)?;
    if !input.is_empty() {
        return Err(Problem::Format);
    }
    Ok(list)
}

fn header(out: &mut Vec<u8>, kind: u8, name: &str) {
    out.push(kind);
    out.extend(name.as_bytes());
    out.push(0);
}

fn text(out: &mut Vec<u8>, name: &str, value: &str) {
    header(out, STRING, name);
    out.extend(value.as_bytes());
    out.push(0);
}

fn number(out: &mut Vec<u8>, name: &str, value: u32) {
    header(out, INT, name);
    out.extend(value.to_le_bytes());
}

impl Entry {
    fn app_id(&self) -> u32 {
        let mut crc = flate2::Crc::new();
        crc.update(self.exe.as_bytes());
        // A renamed shortcut keeps its ID. A new instance can take the old
        // display name, so derive new IDs from the stable target instead.
        crc.update(self.options.as_bytes());
        crc.sum() | 0x8000_0000
    }

    fn write(&self, out: &mut Vec<u8>) {
        number(out, "appid", self.app_id());
        text(out, "AppName", &self.name);
        text(out, "Exe", &self.exe);
        text(out, "StartDir", &self.start);
        text(out, "icon", &self.icon);
        text(out, "ShortcutPath", "");
        text(out, "LaunchOptions", &self.options);
        number(out, "IsHidden", 0);
        number(out, "AllowDesktopConfig", 1);
        number(out, "AllowOverlay", 1);
        header(out, OBJECT, "tags");
        out.extend([END, END]);
    }
}

/// None means no change. Never derive a replacement app ID on rename: Steam Input
/// and artwork are associated with the existing one.
pub(super) fn edit(
    input: Option<&[u8]>,
    entry: &Entry,
    remove: bool,
) -> Result<(Option<Vec<u8>>, bool)> {
    let empty = b"\x00shortcuts\x00\x08\x08";
    let input = input.unwrap_or(empty);
    let doc = object(input)?;
    let [root] = doc.as_slice() else {
        return Err(Problem::Format);
    };
    if root.kind != OBJECT || !root.name.eq_ignore_ascii_case(b"shortcuts") {
        return Err(Problem::Format);
    }
    let mut out = Vec::new();
    out.extend(&root.raw[..root.raw.len() - root.value.len()]);
    let mut found = false;
    let mut ids = HashSet::new();
    let mut count = 0;
    for (index, item) in object(root.value)?.into_iter().enumerate() {
        if item.kind != OBJECT || item.name != index.to_string().as_bytes() {
            return Err(Problem::Format);
        }
        let row = object(item.value)?;
        let get = |key: &[u8], kind| {
            row.iter()
                .find(|f| f.name.eq_ignore_ascii_case(key) && f.kind == kind)
                .map(|f| f.value)
                .ok_or(Problem::Format)
        };
        let id = u32::from_le_bytes(
            get(b"appid", INT)?
                .try_into()
                .map_err(|_| Problem::Format)?,
        );
        if !ids.insert(id) {
            return Err(Problem::Conflict);
        }
        let managed = get(b"LaunchOptions", STRING)? == entry.options.as_bytes();
        if managed {
            if found || get(b"Exe", STRING)? != entry.exe.as_bytes() {
                return Err(Problem::Conflict);
            }
            found = true;
            if remove {
                continue;
            }
            get(b"AppName", STRING)?;
            header(&mut out, OBJECT, &count.to_string());
            for field in row {
                if field.name.eq_ignore_ascii_case(b"AppName") {
                    out.extend(&field.raw[..field.raw.len() - field.value.len() - 1]);
                    out.extend(entry.name.as_bytes());
                    out.push(0);
                } else {
                    out.extend(field.raw);
                }
            }
            out.push(END);
        } else {
            header(&mut out, OBJECT, &count.to_string());
            out.extend(item.value);
        }
        count += 1;
    }
    if !found && !remove {
        if count >= 16384 || ids.contains(&entry.app_id()) {
            return Err(Problem::Conflict);
        }
        header(&mut out, OBJECT, &count.to_string());
        entry.write(&mut out);
    }
    out.extend([END, END]);
    Ok(((out != input).then_some(out), found))
}
