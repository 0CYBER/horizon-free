//! The `console_line` hooks: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A line the server logged (what its console prints and
    /// `logs/latest.log` keeps, including flood notices written to the log):
    /// `level` is `INFO`, `WARN` or `ERROR`, `thread` the thread it names
    /// (`Server thread`) and `message` the line without its time and thread.
    /// Runs on dedicated and integrated servers, heard at the start of the
    /// next server tick in the order logged; lines logged before the first
    /// tick a mod listens are not heard, lines a `console_line` listener logs
    /// itself are not heard, and undelivered lines are discarded at server
    /// shutdown. At most 4096 earliest lines wait between two ticks; later
    /// lines still go to the operator log while their tap copies are dropped
    /// (a `console_line_v2` listener hears how many). A `message` is cut to
    /// its first 8192 bytes and a `thread` to its first 128, at a character
    /// boundary. Server-side.
    #[notes = r#"## Console line

- **`console_line(host, event)`**: every accepted line of the server's log (including flood notices written to the log), for a mod that mirrors the console elsewhere (a Discord console channel) or audits it. Paper has no event for this; plugins add a Log4j appender to the root logger. Lines are collected from every thread while a mod listens and handed over on the server thread at the next tick's start, so a listener may use the host, and undelivered lines are discarded at server shutdown. Each line is kept to 8192 bytes of message and 128 of thread name (cut at a character boundary). At most 4096 earliest lines wait between two ticks (holding at most about 34 MB); later lines still reach the operator log while their tap copies are dropped. A mod that needs the dropped count listens to `console_line_v2` instead. A line logged inside the hook is not heard again, so a listener that logs what it hears does not feed itself."#]
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (NeoForge has no log event; mods add a Log4j appender)",
        paper = "none (plugins add a Log4j appender)"
    )]
    fn console_line();
    /// `console_line` with the tap's overflow count: the same accepted lines
    /// in the same order, plus `dropped`, how many later tap copies were
    /// discarded since the previous tick (reported on the first event of the
    /// batch; `0` on later events). A mod hears both hooks if it implements
    /// both. Server-side.
    #[notes = r#"## Console line overflow

- **`console_line_v2(host, event)`**: `console_line` for a mod that also needs to know when the tap overflowed. It hears the same accepted lines in the same order, with `event.dropped` reporting on the first event of each batch how many later tap copies were dropped since the previous tick (`0` on subsequent events). `console_line` keeps its original signature and firing point, so existing listeners hear nothing new; a mod that implements both hears both. Bundles that use it need `"hooks": @API:console_line_v2@`."#]
    #[hook(
        side = "server",
        contract = "listen",
        target = "horizon_client::game::native_hooks::console_line::Game<'_>::native_console_line_v2",
        neoforge = "none (NeoForge has no log event; mods add a Log4j appender)",
        paper = "none (plugins add a Log4j appender)"
    )]
    fn console_line_v2();
}
