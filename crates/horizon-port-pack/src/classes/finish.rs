//! A small, closed translation for Forge 47 items. Match complete method bodies
//! and constructor references, never execute a class or guess an id from its name.
use super::Reader;
use crate::zip_intake::Archive;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default)]
struct Entry<'a> {
    tag: u8,
    a: u16,
    b: u16,
    text: &'a str,
}
struct Pool<'a>(Vec<Entry<'a>>);
impl<'a> Pool<'a> {
    fn read(r: &mut Reader<'a>) -> Option<Self> {
        if r.u4()? != 0xcafebabe {
            return None;
        }
        if r.u4()? != 61 {
            return None;
        }
        let count = r.u2()? as usize;
        expect(count <= r.bytes.len() / 3 + 1)?;
        let mut entries = vec![Entry::default(); count];
        let mut i = 1;
        while i < count {
            let e = &mut entries[i];
            e.tag = r.u1()?;
            match e.tag {
                1 => {
                    let n = r.u2()? as usize;
                    e.text = std::str::from_utf8(r.take(n)?).unwrap_or("");
                }
                3 | 4 => r.skip(4)?,
                5 | 6 => {
                    r.skip(8)?;
                    i += 1;
                }
                7 | 8 | 16 | 19 | 20 => e.a = r.u2()?,
                9..=12 | 17 | 18 => {
                    e.a = r.u2()?;
                    e.b = r.u2()?;
                }
                15 => {
                    e.a = r.u1()?.into();
                    e.b = r.u2()?;
                }
                _ => return None,
            }
            i += 1;
        }
        Some(Self(entries))
    }
    fn entry(&self, index: u16, tag: u8) -> Option<Entry<'a>> {
        self.0.get(index as usize).copied().filter(|v| v.tag == tag)
    }
    fn text(&self, index: u16) -> Option<&'a str> {
        Some(self.entry(index, 1)?.text)
    }
    fn class(&self, index: u16) -> Option<&'a str> {
        self.text(self.entry(index, 7)?.a)
    }
    fn member(&self, index: u16, tag: u8) -> Option<(&'a str, &'a str, &'a str)> {
        let e = self.entry(index, tag)?;
        let nt = self.entry(e.b, 12)?;
        Some((self.class(e.a)?, self.text(nt.a)?, self.text(nt.b)?))
    }
    fn literal(&self, r: &mut Reader<'_>) -> Option<&'a str> {
        let i = match r.u1()? {
            0x12 => r.u1()?.into(),
            0x13 => r.u2()?,
            _ => return None,
        };
        self.text(self.entry(i, 8)?.a)
    }
}

fn reader(bytes: &[u8]) -> Reader<'_> {
    Reader { bytes, at: 0 }
}
fn expect(ok: bool) -> Option<()> {
    ok.then_some(())
}
fn attribute<'a>(p: &Pool<'a>, r: &mut Reader<'a>, name: &str) -> Option<Option<&'a [u8]>> {
    let mut result = None;
    for _ in 0..r.u2()? {
        let attr = p.text(r.u2()?)?;
        let len = r.u4()? as usize;
        let body = r.take(len)?;
        if attr == name {
            expect(result.replace(body).is_none())?;
        }
    }
    Some(result)
}

const ITEM: &str = "net/minecraft/world/item/Item";
const USE: &str = "(Lnet/minecraft/world/level/Level;Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/InteractionResultHolder;";
const FINISH: &str = "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/level/Level;Lnet/minecraft/world/entity/LivingEntity;)Lnet/minecraft/world/item/ItemStack;";
const PLAYER: &str = "net/minecraft/world/entity/player/Player";
const REG: &str = "net/minecraftforge/registries/DeferredRegister";
const FIELD: &str = "Lnet/minecraftforge/registries/DeferredRegister;";

fn starts(p: &Pool<'_>, code: &[u8]) -> Option<()> {
    let mut r = reader(code);
    expect(
        r.take(3)? == [0x2c, 0x2d, 0xb6]
            && matches!(
                p.member(r.u2()?, 10)?,
                (
                    PLAYER,
                    "startUsingItem" | "m_6672_",
                    "(Lnet/minecraft/world/InteractionHand;)V"
                )
            ),
    )?;
    expect(
        r.take(3)? == [0x2c, 0x2d, 0xb6]
            && matches!(
                p.member(r.u2()?, 10)?,
                (
                    PLAYER,
                    "getItemInHand" | "m_21120_",
                    "(Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/item/ItemStack;"
                )
            ),
    )?;
    expect(
        r.u1()? == 0xb8
            && matches!(
                p.member(r.u2()?, 10)?,
                (
                    "net/minecraft/world/InteractionResultHolder",
                    "consume" | "m_19096_",
                    "(Ljava/lang/Object;)Lnet/minecraft/world/InteractionResultHolder;"
                )
            ),
    )?;
    expect(r.u1()? == 0xb0 && r.at == code.len())
}

fn duration(code: &[u8]) -> Option<u16> {
    match *code {
        [n @ 4..=8, 0xac] => Some((n - 3).into()),
        [0x10, n @ 1..=127, 0xac] => Some(n.into()),
        [0x11, hi, lo, 0xac] => {
            Some(u16::from_be_bytes([hi, lo])).filter(|n| (1..=32767).contains(n))
        }
        _ => None,
    }
}

// Branch offset is relative to ifne. Both paths must return the original stack.
fn finish(p: &Pool<'_>, code: &[u8]) -> Option<Result<(), String>> {
    let mut r = reader(code);
    expect(
        r.take(2)? == [0x2c, 0xb4]
            && matches!(
                p.member(r.u2()?, 9)?,
                (
                    "net/minecraft/world/level/Level",
                    "isClientSide" | "f_46443_",
                    "Z"
                )
            ),
    )?;
    expect(r.u1()? == 0x9a)?;
    let skip = r.u2()?;
    expect(
        r.take(3)? == [0x2b, 4, 0xb6]
            && matches!(
                p.member(r.u2()?, 10)?,
                (
                    "net/minecraft/world/item/ItemStack",
                    "shrink" | "m_41774_",
                    "(I)V"
                )
            ),
    )?;
    match &code[r.at..] {
        [0x2b, 0xb0] if skip == 8 => Some(Ok(())),
        [0xb6..=0xb9, hi, lo, ..] => {
            let (owner, name, _) = p.member(u16::from_be_bytes([*hi, *lo]), 10)?;
            expect(owner.len() <= 256 && name.len() <= 128)?;
            Some(Err(format!(
                "unsupported finishUsingItem call {owner}.{name}"
            )))
        }
        _ => None,
    }
}

fn supplier<'a>(p: &Pool<'a>, boots: &[&[u8]], index: u16) -> Option<&'a str> {
    let dynamic = p.entry(index, 18)?;
    let nt = p.entry(dynamic.b, 12)?;
    expect(p.text(nt.a)? == "get" && p.text(nt.b)? == "()Ljava/util/function/Supplier;")?;
    let mut b = reader(boots.get(dynamic.a as usize)?);
    let factory = p.entry(b.u2()?, 15)?;
    expect(
        factory.a == 6
            && matches!(
                p.member(factory.b, 10)?,
                ("java/lang/invoke/LambdaMetafactory", "metafactory", _)
            ),
    )?;
    expect(b.u2()? == 3 && p.text(p.entry(b.u2()?, 16)?.a)? == "()Ljava/lang/Object;")?;
    let ctor = p.entry(b.u2()?, 15)?;
    let (owner, name, desc) = p.member(ctor.b, 10)?;
    expect(ctor.a == 8 && name == "<init>" && desc == "()V")?;
    // javac targets Item for RegistryObject<Item>, or the concrete class for
    // RegistryObject<MyItem>. Both handles must still be no-arg constructors.
    let result = p.text(p.entry(b.u2()?, 16)?.a)?;
    expect(
        owner.len() <= 512
            && (result == "()Lnet/minecraft/world/item/Item;" || result == format!("()L{owner};"))
            && b.at == b.bytes.len(),
    )?;
    Some(owner)
}

type Bindings = BTreeMap<String, Option<String>>;
fn registrations(
    p: &Pool<'_>,
    this: &str,
    ns: &str,
    code: &[u8],
    bootstrap: &[u8],
) -> Option<Bindings> {
    let mut boots = Vec::new();
    let mut b = reader(bootstrap);
    for _ in 0..b.u2()? {
        let start = b.at;
        b.skip(2)?;
        let n = b.u2()?;
        b.skip(usize::from(n) * 2)?;
        boots.push(&bootstrap[start..b.at]);
    }
    let mut r = reader(code);
    expect(
        r.u1()? == 0xb2
            && p.member(r.u2()?, 9)?
                == (
                    "net/minecraftforge/registries/ForgeRegistries",
                    "ITEMS",
                    "Lnet/minecraftforge/registries/IForgeRegistry;",
                ),
    )?;
    expect(
        p.literal(&mut r)? == ns
            && r.u1()? == 0xb8
            && p.member(r.u2()?, 10)?
                == (
                    REG,
                    "create",
                    "(Lnet/minecraftforge/registries/IForgeRegistry;Ljava/lang/String;)Lnet/minecraftforge/registries/DeferredRegister;",
                ),
    )?;
    expect(r.u1()? == 0xb3)?;
    let field = p.member(r.u2()?, 9)?;
    expect(field.0 == this && field.2 == FIELD)?;
    let mut result = Bindings::new();
    while r.u1()? == 0xb2 {
        expect(p.member(r.u2()?, 9)? == field)?;
        let id = p.literal(&mut r)?;
        expect(id.len() <= 256 && r.u1()? == 0xba)?;
        let owner = supplier(p, &boots, r.u2()?)?;
        expect(
            owner.len() <= 512
                && r.take(3)? == [0, 0, 0xb6]
                && p.member(r.u2()?, 10)?
                    == (
                        REG,
                        "register",
                        "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/minecraftforge/registries/RegistryObject;",
                    ),
        )?;
        expect(r.u1()? == 0xb3)?;
        let target = p.member(r.u2()?, 9)?;
        expect(target.0 == this && target.2 == "Lnet/minecraftforge/registries/RegistryObject;")?;
        result
            .entry(id.into())
            .and_modify(|v| *v = None)
            .or_insert_with(|| Some(owner.into()));
    }
    expect(r.at == code.len() && code.last() == Some(&0xb1))?;
    Some(result)
}

type Action = Result<u16, String>;
#[derive(Default)]
struct Scan {
    bindings: Bindings,
    actions: BTreeMap<String, Action>,
}

impl Scan {
    fn class(&mut self, bytes: &[u8], path: &str, ns: &str) -> Option<()> {
        let mut r = reader(bytes);
        let p = Pool::read(&mut r)?;
        r.skip(2)?;
        let this = p.class(r.u2()?)?;
        expect(this == path && this.len() <= 512)?;
        let item = p.class(r.u2()?)? == ITEM;
        let interfaces = r.u2()?;
        r.skip(usize::from(interfaces) * 2)?;
        for _ in 0..r.u2()? {
            r.skip(6)?;
            attribute(&p, &mut r, "")?;
        }
        let (mut init, mut ticks, mut start, mut action) = (None, None, false, None);
        for _ in 0..r.u2()? {
            let flags = r.u2()?;
            let name = p.text(r.u2()?)?;
            let desc = p.text(r.u2()?)?;
            let Some(body) = attribute(&p, &mut r, "Code")? else {
                continue;
            };
            let mut c = reader(body);
            c.skip(4)?;
            let size = c.u4()? as usize;
            let code = c.take(size)?;
            let handlers = c.u2()?;
            if handlers != 0 || size > 65535 {
                if item && matches!(name, "finishUsingItem" | "m_5922_") && desc == FINISH {
                    let why = if handlers != 0 {
                        "exception handlers"
                    } else {
                        "oversized code"
                    };
                    action = Some(Err(format!("unsupported finishUsingItem {why}")));
                }
                continue;
            }
            if name == "<clinit>" && desc == "()V" && flags == 8 {
                init = Some(code);
            }
            if !item || flags & (1 | 8 | 32 | 256) != 1 {
                continue;
            }
            match (name, desc) {
                ("getUseDuration" | "m_8105_", "(Lnet/minecraft/world/item/ItemStack;)I") => {
                    ticks = Some(duration(code)?)
                }
                ("use" | "m_7203_", USE) => {
                    starts(&p, code)?;
                    start = true;
                }
                ("finishUsingItem" | "m_5922_", FINISH) => {
                    action =
                        Some(finish(&p, code).unwrap_or_else(|| {
                            Err("unsupported finishUsingItem instructions".into())
                        }))
                }
                _ => {}
            }
        }
        let bootstrap = attribute(&p, &mut r, "BootstrapMethods")?;
        expect(r.at == bytes.len())?;
        if let (Some(code), Some(boots)) = (init, bootstrap)
            && let Some(bindings) = registrations(&p, this, ns, code, boots)
        {
            for (id, owner) in bindings {
                self.bindings
                    .entry(id)
                    .and_modify(|v| *v = None)
                    .or_insert(owner);
            }
        }
        if let (true, Some(ticks), Some(result)) = (start, ticks, action) {
            self.actions.insert(this.into(), result.map(|()| ticks));
        }
        Some(())
    }
}

// Only the exact Forge line and Minecraft lower bound this translation targets.
fn forge47(zip: &mut Archive<std::fs::File>, ns: &str) -> Option<()> {
    let entry = zip.by_name("META-INF/mods.toml").ok()?;
    let size = entry.size();
    let text = crate::entry::read_text(entry, size, 1 << 20).ok()?;
    let meta = toml::from_str::<toml::Table>(&text).ok()?;
    expect(
        meta.get("modLoader")?.as_str()? == "javafml"
            && meta.get("loaderVersion")?.as_str()?.starts_with("[47,"),
    )?;
    let deps = meta.get("dependencies")?.get(ns)?.as_array()?;
    expect(deps.iter().any(|d| {
        d.get("modId").and_then(toml::Value::as_str) == Some("minecraft")
            && matches!(
                d.get("versionRange").and_then(toml::Value::as_str),
                Some("[1.20.1]" | "[1.20.1,1.21)" | "[1.20.1,1.20.2)")
            )
    }))
}

pub(crate) fn collect(zip: &mut Archive<std::fs::File>, ns: &str) -> BTreeMap<String, Action> {
    if forge47(zip, ns).is_none() {
        return BTreeMap::new();
    }
    let mut scan = Scan::default();
    let mut budget = crate::entry::Budget::new(32 << 20);
    for i in 0..zip.len() {
        let Ok(entry) = zip.by_index(i) else {
            return BTreeMap::new();
        };
        let Ok(name) = entry.name() else {
            return BTreeMap::new();
        };
        let Some(path) = name.strip_suffix(".class") else {
            continue;
        };
        let path = path.to_owned();
        let size = entry.size();
        let Ok(bytes) = budget.read(entry, size, 1 << 20) else {
            return BTreeMap::new();
        };
        scan.class(&bytes, &path, ns);
    }
    scan.bindings
        .into_iter()
        .filter_map(|(id, owner)| Some((id, scan.actions.get(&owner?)?.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_the_whole_callback_on_an_extra_call_or_wrong_branch() {
        let utf = |text| Entry {
            tag: 1,
            text,
            ..Entry::default()
        };
        let link = |tag, a, b| Entry {
            tag,
            a,
            b,
            ..Entry::default()
        };
        let p = Pool(vec![
            Entry::default(),
            utf("net/minecraft/world/level/Level"),
            link(7, 1, 0),
            utf("isClientSide"),
            utf("Z"),
            link(12, 3, 4),
            link(9, 2, 5),
            utf("net/minecraft/world/item/ItemStack"),
            link(7, 7, 0),
            utf("shrink"),
            utf("(I)V"),
            link(12, 9, 10),
            link(10, 8, 11),
            utf("extra"),
            utf("()V"),
            link(12, 13, 14),
            link(10, 8, 15),
        ]);
        let mut good = vec![
            0x2c, 0xb4, 0, 6, 0x9a, 0, 8, 0x2b, 4, 0xb6, 0, 12, 0x2b, 0xb0,
        ];
        assert_eq!(finish(&p, &good), Some(Ok(())));
        for n in 0..good.len() {
            assert!(finish(&p, &good[..n]).is_none());
        }
        good[4] = 0x99;
        assert!(finish(&p, &good).is_none());
        good[4] = 0x9a;
        good[6] = 11;
        assert!(finish(&p, &good).is_none());
        good.splice(12..12, [0xb8, 0, 16]);
        assert!(finish(&p, &good).unwrap().unwrap_err().ends_with(".extra"));
    }

    #[test]
    fn constant_positive_ticks_only() {
        assert_eq!(duration(&[0x10, 20, 0xac]), Some(20));
        for bad in [
            &[3, 0xac][..],
            &[0x10, 255, 0xac],
            &[4, 0xac, 0],
            &[0x11, 128, 0, 0xac],
        ] {
            assert_eq!(duration(bad), None);
        }
    }
}
