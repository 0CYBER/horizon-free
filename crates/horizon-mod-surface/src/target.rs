//! A game function's path as a mod writes it (`[[native.mixin]]` targets and bridges), parsed and
//! keyed the one way the function index, the patch step and the fit checks all match it.

/// A type or path without its generic arguments or spaces: `Game<'_>` is `Game`.
pub fn plain(text: &str) -> String {
    let mut depth = 0usize;
    text.chars()
        .filter(|&c| match c {
            '<' => {
                depth += 1;
                false
            }
            '>' => {
                depth = depth.saturating_sub(1);
                false
            }
            c => depth == 0 && !c.is_whitespace(),
        })
        .collect()
}

/// A target's path: what comes before its last segment, its name, and for a trait method
/// (`module::<Type as Trait>::name`) the module, the type without generic arguments or spaces,
/// and the trait's last segment.
pub struct TargetPath<'a> {
    pub front: &'a str,
    pub name: &'a str,
    pub qualified: Option<(&'a str, String, String)>,
}

/// The one parse of a target; `None` for a text with no `::`.
pub fn target_path(target: &str) -> Option<TargetPath<'_>> {
    let (front, name) = target.rsplit_once("::")?;
    let qualified = front.split_once("::<").and_then(|(module, rest)| {
        let (ty, tr) = rest.strip_suffix('>')?.split_once(" as ")?;
        let tr = plain(tr);
        let last = tr.rsplit("::").next().unwrap_or_default().to_owned();
        Some((module, plain(ty), last))
    });
    Some(TargetPath {
        front,
        name,
        qualified,
    })
}

/// A target as the function index keys it: no generic arguments or spaces, and a trait method's
/// trait by its last segment (`m::<GameLevel as LevelAccess>::block_state`), as the copy finds it.
pub fn key(target: &str) -> String {
    match target_path(target) {
        None => plain(target),
        Some(TargetPath {
            qualified: Some((module, ty, tr)),
            name,
            ..
        }) => format!("{}::<{ty} as {tr}>::{name}", plain(module)),
        Some(TargetPath { front, name, .. }) => format!("{}::{name}", plain(front)),
    }
}
