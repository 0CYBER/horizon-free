//! Engine-independent storage and registration machinery shared by the game and mod API.

/// Longest production guest-call budget, in milliseconds (one epoch tick is about 1 ms).
/// Payload ingress deadlines must exceed this so a load call cannot exhaust a queued payload.
pub const MAX_GUEST_CALL_BUDGET_MILLIS: u64 = 30_000;

/// Maximum UTF-8 byte length of a declared general entity type key (`namespace:path`), shared
/// between registration and the `horizon:general_entity` network payload.
pub const GENERAL_ENTITY_MAX_KEY_BYTES: usize = 256;

pub mod attachments;
pub mod byte_channel;
/// A level's capability generations, which kept capabilities compare (arismoko/horizon#3446).
pub mod capability_generations;
pub mod dispatch_failures;
/// Load-owned registry names and numeric slots, without game or API key types.
pub mod registry_keys;

pub mod block_definitions;
pub mod block_entities;
/// Immutable hook subscription bitsets, resolved once at installation.
pub mod subscribers;
/// Session-only watered-area indexes, shared by server gameplay and the mod disable boundary.
pub mod water_tickets;
