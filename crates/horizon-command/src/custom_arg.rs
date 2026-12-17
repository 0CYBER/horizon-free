//! Custom command argument types registered by mods, decoupled from the mod API.
use super::Registries;
use horizon_client_core::text::Text;
use std::{fmt, sync::Arc};

/// How much of the command line a registered custom argument takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomArgumentKind {
    /// One word, as Brigadier's `word` string: ASCII letters and digits, and `_ - . +`. It ends
    /// at the first other character, a space included.
    Word,
    /// The rest of the line, spaces included.
    Greedy,
    /// One token: every character up to the next space or the end of the line, at least one.
    Token,
    /// A word or a quoted phrase.
    Quotable,
    /// One vanilla identifier (`minecraft:resource_location`): lowercase ASCII letters and digits,
    /// and `_ - . : /`, stopping at the first other character. The parser receives the original
    /// spelling as written.
    Id,
    /// A 32-bit signed integer bounded to `[min, max]`, validated before `parse` sees the digits.
    Integer { min: i32, max: i32 },
    /// A 64-bit signed integer bounded to `[min, max]`, validated before `parse` sees the digits.
    Long { min: i64, max: i64 },
}

/// One completion a registered custom argument offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomSuggestion {
    /// The text that replaces the typed prefix, or the part of it `replace_start` sends the
    /// replacement from.
    pub text: String,
    /// An optional explanation shown beside the completion.
    pub tooltip: Option<String>,
    /// The byte offset into the prefix where the replacement starts; `None` replaces the whole
    /// prefix. A mod uses it to complete one token inside a greedy text argument.
    pub replace_start: Option<usize>,
}

/// A mod's registered argument type, as the dispatcher parses and completes it.
///
/// The mod API object lives above this crate; the game adapts it into these closures so command
/// parsing stays independent of the mod API.
#[derive(Clone)]
pub struct CustomArgument {
    pub(super) id: Arc<str>,
    pub(super) kind: CustomArgumentKind,
    pub(super) parse: Arc<dyn Fn(&str) -> Result<String, Text> + Send + Sync>,
    pub(super) suggest: Arc<dyn Fn(&Registries, &str) -> Vec<CustomSuggestion> + Send + Sync>,
}

impl fmt::Debug for CustomArgument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomArgument")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .finish()
    }
}

impl CustomArgument {
    /// A custom argument type `id` (such as `mymod:machine`) that reads a [`CustomArgumentKind`],
    /// validates it with `parse` and completes it with `suggest`, which also sees the registries
    /// the request is for (the sender and their permission).
    pub fn new(
        id: impl Into<Arc<str>>,
        kind: CustomArgumentKind,
        parse: impl Fn(&str) -> Result<String, Text> + Send + Sync + 'static,
        suggest: impl Fn(&Registries, &str) -> Vec<CustomSuggestion> + Send + Sync + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            parse: Arc::new(parse),
            suggest: Arc::new(suggest),
        }
    }
    /// The registered type's namespaced id.
    pub fn id(&self) -> &str {
        &self.id
    }
    /// How much of the line the argument takes.
    pub fn kind(&self) -> CustomArgumentKind {
        self.kind
    }
}

#[cfg(test)]
mod bounded_tests {
    use super::*;
    use crate::{Arg, ArgType, Dispatcher, Registries};

    #[test]
    fn a_long_argument_reads_past_int_and_refuses_out_of_range() {
        let mut dispatcher = Dispatcher::new();
        let root = dispatcher.literal(0, "big");
        let n = dispatcher.argument(
            root,
            "n",
            ArgType::Long {
                min: -5,
                max: 9_000_000_000,
            },
        );
        dispatcher.executes(n, "test");
        let registries = Registries::default();

        for value in [-5i64, 0, 9_000_000_000] {
            let parsed = dispatcher.parse(&format!("big {value}"), &registries);
            let (ctx, _) = parsed.executable().unwrap();
            assert_eq!(ctx.get("n"), Some(&Arg::Long(value)));
        }
        let low = dispatcher
            .parse("big -6", &registries)
            .executable()
            .unwrap_err();
        assert_eq!(low.message.translation_key(), Some("argument.long.low"));
        let high = dispatcher
            .parse("big 9000000001", &registries)
            .executable()
            .unwrap_err();
        assert_eq!(high.message.translation_key(), Some("argument.long.big"));
        assert!(
            dispatcher
                .parse("big 1.5", &registries)
                .executable()
                .is_err()
        );
    }

    #[test]
    fn a_custom_integer_argument_is_bounded_before_its_parser() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let int_arg = ArgType::Custom(CustomArgument::new(
            "example:stack",
            CustomArgumentKind::Integer { min: 1, max: 64 },
            move |input| {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(format!("{input} items"))
            },
            |_, _| Vec::new(),
        ));
        let long_arg = ArgType::Custom(CustomArgument::new(
            "example:epoch",
            CustomArgumentKind::Long {
                min: -10,
                max: 5_000_000_000,
            },
            |input| Ok(format!("t={input}")),
            |_, _| Vec::new(),
        ));
        let mut dispatcher = Dispatcher::new();
        let give = dispatcher.literal(0, "bounded");
        let count = dispatcher.argument(give, "count", int_arg);
        dispatcher.executes(count, "test");
        let epoch = dispatcher.literal(give, "epoch");
        let ts = dispatcher.argument(epoch, "ts", long_arg);
        dispatcher.executes(ts, "test");
        let registries = Registries::default();

        let low = dispatcher
            .parse("bounded 0", &registries)
            .executable()
            .unwrap_err();
        assert_eq!(low.message.translation_key(), Some("argument.integer.low"));
        let high = dispatcher
            .parse("bounded 65", &registries)
            .executable()
            .unwrap_err();
        assert_eq!(high.message.translation_key(), Some("argument.integer.big"));
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "out-of-range inputs are rejected before the custom parser runs"
        );

        let parsed = dispatcher.parse("bounded 64", &registries);
        let (ctx, _) = parsed.executable().unwrap();
        assert_eq!(
            ctx.get("count"),
            Some(&Arg::Custom {
                kind: "example:stack".into(),
                value: "64 items".into(),
            })
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        let parsed = dispatcher.parse("bounded epoch 5000000000", &registries);
        let (ctx, _) = parsed.executable().unwrap();
        assert_eq!(
            ctx.get("ts"),
            Some(&Arg::Custom {
                kind: "example:epoch".into(),
                value: "t=5000000000".into(),
            })
        );
        let long_high = dispatcher
            .parse("bounded epoch 5000000001", &registries)
            .executable()
            .unwrap_err();
        assert_eq!(
            long_high.message.translation_key(),
            Some("argument.long.big")
        );
    }
}
