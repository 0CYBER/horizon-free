//! `TestCommand`'s `locate`, `pos` and `create`.

use super::host::{CommandHost, R};
use horizon_client::{
    command::{Arg, Context},
    text::{self, ClickEvent, Style, Text},
};
use horizon_world::worldgen::structure::Rotation;

/// Block coordinates of a test instance block.
pub type Pos = (i32, i32, i32);

/// What `/test locate`, `/test pos`, and `/test create` need from the game.
pub trait TestLocateHost: CommandHost {
    /// Registered `minecraft:test_instance` ids matching `pattern`.
    fn select_test_instances(&self, pattern: &str) -> Vec<String>;
    /// Sends a system message when the command source is not silent (`sendSystemMessage`).
    fn system_message_if_audible(&mut self, message: Text);
    /// The block containing the command source's position.
    fn test_source_block(&self) -> Pos;
    /// Current dimension id (`minecraft:overworld`, ...).
    fn current_dim_id(&self) -> String;
    /// Finds test instance blocks within 250 blocks across all loaded dimensions whose test is in `selected`.
    fn find_selected_test_positions(
        &mut self,
        center: Pos,
        selected: &[String],
    ) -> Vec<(Pos, String, Rotation)>;
    /// Current player's block position and `(yaw, pitch)` rounded down, if a player exists.
    fn player_pose(&self) -> Option<([i32; 3], i32, i32)>;
    /// Picks the block targeted by the source player (`source.getPlayerOrException().pick(10, 1, false)`).
    fn pick_source_player_block(&mut self) -> R<Pos>;
    /// Finds a test instance block within `radius` whose structure box contains `target`.
    fn find_containing_test_block(&self, target: Pos, radius: i32) -> Option<Pos>;
    /// Origin corner (`min`) of `block`'s test structure box.
    fn test_structure_origin(&self, block: Pos) -> Option<[i32; 3]>;
    /// Display name of the test instance block at `block`.
    fn test_name(&self, block: Pos) -> Text;
    /// Highlights `absolute` with `relative` offset for the issuer.
    fn highlight_test_pos(&mut self, absolute: [i32; 3], relative: [i32; 3]);
    /// Creates the empty test structure (`key`, `size`) around the source, laying its bedrock floor,
    /// and returns the new test instance block's display name.
    fn create_test_structure(&mut self, key: &str, size: [i32; 3]) -> Text;
}

/// `Rotation.rotate(Direction.NORTH)` as `(dx, dz)` and the `toYRot` of the
/// opposite direction.
fn north_turned(rotation: Rotation) -> ((i32, i32), i32) {
    match rotation {
        Rotation::None => ((0, -1), 0),
        Rotation::Clockwise90 => ((1, 0), 90),
        Rotation::Clockwise180 => ((0, 1), 180),
        Rotation::Counterclockwise90 => ((-1, 0), 270),
    }
}

/// `String.format("/execute in %s run tp @s %d %d %d %d 0", ..)` of `locate`.
fn locate_command(dimension: &str, at: Pos, y_rot: i32) -> String {
    format!(
        "/execute in {dimension} run tp @s {} {} {} {y_rot} 0",
        at.0, at.1, at.2
    )
}

/// `Mth.floor(Mth.sqrt(dx * dx + dz * dz))` over ints.
fn horizontal_distance(dx: i32, dz: i32) -> i32 {
    ((dx.wrapping_mul(dx).wrapping_add(dz.wrapping_mul(dz))) as f32)
        .sqrt()
        .floor() as i32
}

/// The text of a clickable bracketed position:
/// `ComponentUtils.wrapInSquareBrackets`, so the brackets are the
/// `chat.square_brackets` translation's.
fn link(inner: Text, color: u32, command: String) -> Text {
    Text::translate("chat.square_brackets", &[inner]).with_style(&Style {
        click: Some(ClickEvent::SuggestCommand(command)),
        hover: Some(std::sync::Arc::new(Text::translate(
            "chat.coordinates.tooltip",
            &[],
        ))),
        ..Style::color(color)
    })
}

fn path_of(dimension: &str) -> &str {
    dimension.split_once(':').map_or(dimension, |(_, p)| p)
}

/// `TestCommand.locate`.
pub fn test_locate(host: &mut dyn TestLocateHost, ctx: &Context) -> R<i32> {
    let selected: Vec<String> = match ctx.get("tests") {
        Some(Arg::Str(pattern)) => host.select_test_instances(pattern),
        _ => Vec::new(),
    };
    // `Result.selectFromRegistry` (26.4): a selector matching no test
    // instance fails the command before anything is searched or sent.
    if selected.is_empty()
        && let Some(Arg::Str(pattern)) = ctx.get("tests")
    {
        return Err(host.error(
            "argument.resource_selector.not_found",
            &[pattern, &"minecraft:test_instance"],
        ));
    }
    // CommandSourceStack.sendSystemMessage: no feedback rule.
    host.system_message_if_audible(Text::translate("commands.test.locate.started", &[]));
    let center = host.test_source_block();
    let source_dim = host.current_dim_id();
    let found = if selected.is_empty() {
        Vec::new()
    } else {
        host.find_selected_test_positions(center, &selected)
    };
    let mut dimensions: Vec<String> = Vec::new();
    for (pos, dimension, rotation) in &found {
        if !dimensions.contains(dimension) {
            dimensions.push(dimension.clone());
        }
        let ((dx, dz), y_rot) = north_turned(*rotation);
        let tp = (pos.0 + dx * 3, pos.1, pos.2 + dz * 3);
        let command = locate_command(dimension, tp, y_rot);
        let coordinates = link(
            Text::tr("chat.coordinates", &[&pos.0, &pos.1, &pos.2])
                .append(format!(" ->[{}]", path_of(dimension))),
            text::GREEN,
            command,
        );
        let distance = if *dimension == source_dim {
            horizontal_distance(center.0 - pos.0, center.2 - pos.2).to_string()
        } else {
            "N/A".to_owned()
        };
        host.feedback_unbroadcast(Text::translate(
            "commands.test.locate.found",
            &[coordinates, Text::literal(distance)],
        ));
    }
    let count = found.len() as i32;
    if count == 0 {
        return Err(host.error("commands.test.error.no_test_instances", &[]));
    }
    output_player_coordinates(host, &dimensions);
    host.feedback(Text::translate(
        "commands.test.locate.done",
        &[Text::literal(count.to_string())],
    ));
    Ok(count)
}

/// `outputPlayerCoordinates`.
fn output_player_coordinates(host: &mut dyn TestLocateHost, test_dimensions: &[String]) {
    let Some((at, yaw, pitch)) = host.player_pose() else {
        return;
    };
    let dimension = host.current_dim_id();
    // isPlayerInCurrentTestDimension
    if test_dimensions.len() <= 1
        && test_dimensions.contains(&dimension)
        && test_dimensions.iter().any(|d| d == "minecraft:overworld")
    {
        return;
    }
    let command = format!(
        "/execute in {dimension} run tp @s {} {} {} {yaw} {pitch}",
        at[0], at[1], at[2]
    );
    let coordinates = link(
        Text::translate(
            "test.player.coordinates",
            &[
                Text::literal(at[0].to_string()),
                Text::literal(at[1].to_string()),
                Text::literal(at[2].to_string()),
                Text::literal(path_of(&dimension).to_owned()),
            ],
        ),
        text::GOLD,
        command,
    );
    host.feedback_unbroadcast(coordinates);
}

/// `TestCommand.showPos`, but for the highlight the client draws
/// (`ClientboundGameTestHighlightPosPacket`).
pub fn test_show_pos(host: &mut dyn TestLocateHost, ctx: &Context) -> R<i32> {
    let target = host.pick_source_player_block()?;
    let var = match ctx.get("var") {
        Some(Arg::Str(v)) => v.clone(),
        _ => "pos".to_owned(),
    };
    let found = host
        .find_containing_test_block(target, 15)
        .or_else(|| host.find_containing_test_block(target, 250));
    let Some(block) = found else {
        return Err(host.error(
            "commands.test.error.no_test_containing_pos",
            &[&target.0, &target.1, &target.2],
        ));
    };
    let Some(origin) = host.test_structure_origin(block) else {
        return Err(host.error("commands.test.error.test_instance_not_found", &[]));
    };
    let relative = [
        target.0 - origin[0],
        target.1 - origin[1],
        target.2 - origin[2],
    ];
    let description = format!("{}, {}, {}", relative[0], relative[1], relative[2]);
    let coords = Text::translate(
        "commands.test.coordinates",
        &relative.map(|v| Text::literal(v.to_string())),
    )
    .with_style(&Style {
        bold: Some(true),
        click: Some(ClickEvent::CopyToClipboard(format!(
            "final BlockPos {var} = new BlockPos({description});"
        ))),
        hover: Some(std::sync::Arc::new(Text::translate(
            "commands.test.coordinates.copy",
            &[],
        ))),
        ..Style::color(text::GREEN)
    });
    let name = host.test_name(block).plain();
    host.feedback_unbroadcast(Text::translate(
        "commands.test.relative_position",
        &[Text::literal(name), coords],
    ));
    host.highlight_test_pos([target.0, target.1, target.2], relative);
    Ok(1)
}

/// `TestCommand.createNewStructure`.
pub fn test_create(host: &mut dyn TestLocateHost, ctx: &Context) -> R<i32> {
    let int = |name: &str, default: i32| match ctx.get(name) {
        Some(Arg::Int(v)) => *v,
        _ => default,
    };
    let Some(Arg::Resource(id)) = ctx.get("id") else {
        return Ok(0);
    };
    let key = if id.contains(':') {
        id.clone()
    } else {
        format!("minecraft:{id}")
    };
    // `create <id> <width>` is a cube.
    let width = int("width", 5);
    let size = if ctx.get("height").is_some() {
        [width, int("height", 5), int("depth", 5)]
    } else {
        [width; 3]
    };
    if size.iter().any(|&v| v > 48) {
        return Err(host.error("commands.test.error.too_large", &[&48]));
    }
    let name = host.create_test_structure(&key, size);
    host.feedback(Text::translate("commands.test.create.success", &[name]));
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_teleports_three_blocks_in_front_of_the_rotated_north_face() {
        // Rotation.rotate(Direction.NORTH) and the toYRot of its opposite.
        assert_eq!(north_turned(Rotation::None), ((0, -1), 0));
        assert_eq!(north_turned(Rotation::Clockwise90), ((1, 0), 90));
        assert_eq!(north_turned(Rotation::Clockwise180), ((0, 1), 180));
        assert_eq!(north_turned(Rotation::Counterclockwise90), ((-1, 0), 270));
        assert_eq!(
            locate_command("minecraft:the_nether", (1, 64, -3), 90),
            "/execute in minecraft:the_nether run tp @s 1 64 -3 90 0"
        );
    }

    #[test]
    fn a_locate_link_wraps_its_coordinates_in_the_translated_brackets() {
        // ComponentUtils.wrapInSquareBrackets: the brackets come from the
        // chat.square_brackets translation, not a literal pair.
        let brackets = horizon_client::lang::Language::of(
            horizon_client::lang::DEFAULT,
            [("chat.square_brackets".to_owned(), "〈%s〉".to_owned())],
        );
        let (link, _) = horizon_client::lang::scoped(brackets, || {
            link(
                Text::literal("1 64 0"),
                text::GREEN,
                "/execute in minecraft:overworld run tp @s 1 64 0 0 0".to_owned(),
            )
        });
        assert_eq!(link.plain(), "〈1 64 0〉");
        let component = link.component();
        assert_eq!(
            component["translate"],
            serde_json::json!("chat.square_brackets")
        );
        assert_eq!(component["with"][0]["text"], serde_json::json!("1 64 0"));
    }

    #[test]
    fn the_distance_is_the_floored_horizontal_one() {
        assert_eq!(horizontal_distance(3, 4), 5);
        assert_eq!(horizontal_distance(-1, 1), 1);
        assert_eq!(path_of("minecraft:overworld"), "overworld");
    }
}
