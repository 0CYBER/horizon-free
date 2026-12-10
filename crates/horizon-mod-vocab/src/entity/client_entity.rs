//! Per-client fake entities, a standing per-viewer override of an entity's data, and the body of a
//! scoreboard team packet.
use crate::*;

/// One entry of an entity's data as the client reads it (`SynchedEntityData`): its index, the
/// `EntityDataSerializers` id and the serializer's value exactly as it goes on the wire. The game
/// decodes the entry whole before anything is sent, so a value that does not read as that
/// serializer is refused (`ClientEntityRefusal::InvalidData`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct EntityDataItem {
    /// The entry's index in the entity's data (a text display's text, say).
    pub index: u8,
    /// The `EntityDataSerializers` registry id.
    pub serializer: i32,
    /// The value, in the serializer's wire form.
    pub value: Vec<u8>,
}
impl EntityDataItem {
    /// An entry of the given index, serializer and wire value.
    pub fn new(index: u8, serializer: i32, value: Vec<u8>) -> Self {
        Self {
            index,
            serializer,
            value,
        }
    }
}

/// An entity only one player's client is shown (`player_spawn_client_entity`): it exists on that client
/// alone, the server's level never holds it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ClientEntitySpec {
    /// The entity type, for example `minecraft:text_display`.
    pub kind: Identifier,
    /// Where it appears.
    pub position: [f64; 3],
    /// Its yaw in degrees.
    pub yaw: f32,
    /// Its pitch in degrees.
    pub pitch: f32,
    /// Its data entries, sent with the spawn.
    pub data: Vec<EntityDataItem>,
}
impl ClientEntitySpec {
    /// A fake entity of this type at `position`, facing south and level, with no data.
    pub fn new(kind: Identifier, position: [f64; 3]) -> Self {
        Self {
            kind,
            position,
            yaw: 0.0,
            pitch: 0.0,
            data: Vec::new(),
        }
    }
}

/// Why a per-client entity call did nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ClientEntityRefusal {
    /// The call was made on a client; these are the server's.
    Client,
    /// The viewer handle no longer identifies a player in the server's list.
    Stale,
    /// The viewer has no connection to send to (a fake player).
    NoConnection,
    /// The entity type is not a registered one, or is a player (a client cannot be shown a
    /// player that is not in its Tab list).
    UnknownKind,
    /// A data entry does not decode as its serializer, or the packet would not fit one frame.
    InvalidData,
    /// The id names no fake entity this viewer holds (never spawned, already removed).
    UnknownEntity,
    /// The viewer already holds the most fake entities a client may (4096).
    TooMany,
    /// A stack handed to `player_set_client_entity_equipment` is not a valid stack.
    Stack(StackWriteError),
}
impl From<StackWriteError> for ClientEntityRefusal {
    fn from(error: StackWriteError) -> Self {
        Self::Stack(error)
    }
}
impl crate::NoBackend for ClientEntityRefusal {
    fn no_backend() -> Self {
        Self::Stale
    }
}

/// How a scoreboard team looks on one client (`ClientboundSetPlayerTeamPacket.Parameters`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct TeamParameters {
    /// The team's display name.
    pub display_name: Text,
    /// Shown before each member's name.
    pub prefix: Text,
    /// Shown after each member's name.
    pub suffix: Text,
    /// `Team.Visibility` id: 0 always, 1 never, 2 hide for other teams, 3 hide for own team.
    pub name_tag_visibility: i32,
    /// `Team.CollisionRule` id: 0 always, 1 never, 2 push other teams, 3 push own team.
    pub collision_rule: i32,
    /// The team colour (`ChatFormatting` id 0 black to 15 white), which also colours the glow
    /// outline of its members; `None` for no colour.
    pub color: Option<i32>,
    /// Bit 0 allows friendly fire, bit 1 shows invisible teammates.
    pub options: i8,
}
impl TeamParameters {
    /// Empty texts, name tags always shown, collisions on, no colour and no options.
    pub fn new() -> Self {
        Self {
            display_name: Text::literal(""),
            prefix: Text::literal(""),
            suffix: Text::literal(""),
            name_tag_visibility: 0,
            collision_rule: 0,
            color: None,
            options: 0,
        }
    }
}
impl Default for TeamParameters {
    fn default() -> Self {
        Self::new()
    }
}

/// One `ClientboundSetPlayerTeamPacket`: what a client is told about a scoreboard team. Members
/// are entry names, a player's name or an entity's UUID string.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum TeamPacketSpec {
    /// Adds the team with these parameters and members (method 0).
    Create {
        /// The team's name.
        name: String,
        /// How the team looks.
        parameters: TeamParameters,
        /// The members' entry names.
        players: Vec<String>,
    },
    /// Removes the team (method 1).
    Remove {
        /// The team's name.
        name: String,
    },
    /// Changes the team's parameters (method 2).
    Update {
        /// The team's name.
        name: String,
        /// How the team looks now.
        parameters: TeamParameters,
    },
    /// Adds members to the team (method 3).
    Join {
        /// The team's name.
        name: String,
        /// The entry names that join.
        players: Vec<String>,
    },
    /// Removes members from the team (method 4).
    Leave {
        /// The team's name.
        name: String,
        /// The entry names that leave.
        players: Vec<String>,
    },
}

/// Why `team_packet_body` made no body.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum TeamPacketError {
    /// The call was made on a client; this is the server's.
    Client,
    /// A team name or a member entry over 32 767 characters (the string limit the client reads).
    InvalidName,
    /// A text the boundary refuses (nested too deep, malformed...), or one the network
    /// encoding cannot carry.
    InvalidText,
}
impl crate::NoBackend for TeamPacketError {
    fn no_backend() -> Self {
        Self::Client
    }
}
