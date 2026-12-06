//! naga's GLSL frontend with the nesting shader packs need, on a stack sized for it.

use std::cell::Cell;

use naga::Module;
use naga::front::glsl::{Error, ErrorKind, Frontend, Options, ParseErrors};

/// The active recursive parse and lowering steps `parse_glsl` allows (naga's own default is 32).
/// Every block, `else if`, bracket, call, operator of a chain and array dimension is a step;
/// Complementary's terrain programs need 34. The module the parse returns is validated and
/// written by wgpu's backends, which recurse per level of it too: the limit stays near what
/// packs need rather than what the parse's own stack would hold.
pub const GLSL_NESTING_LIMIT: u16 = 64;

/// The stack `on_glsl_stack` runs on. Measured on Windows at `GLSL_NESTING_LIMIT`, a debug build
/// takes up to about 2.9 MiB to parse (45 KiB a step) and 3 MiB to validate the module (nested
/// `if`s and loops); an optimized one 160 KiB and 256 KiB. This leaves five times the debug
/// figure. It is reserved, not committed, until the work reaches it.
pub const GLSL_PARSE_STACK: usize = 16 << 20;

thread_local! {
    /// Whether this thread is `on_glsl_stack`'s.
    static ON_GLSL_STACK: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` on a thread of its own with `GLSL_PARSE_STACK`: parsing a shader with `parse_glsl`
/// and validating the module, whose recursion the nesting limit bounds, then fit whatever stack
/// the caller has. A panic in `f` is raised again on the caller's thread, with its message, as
/// if `f` had run there. `Err` where the thread cannot be started, with the reason.
pub fn on_glsl_stack<T: Send>(f: impl FnOnce() -> T + Send) -> Result<T, String> {
    on_stack(GLSL_PARSE_STACK, f)
}

/// Spawns `f` on a thread named `name` with `GLSL_PARSE_STACK`, for work that hands the modules
/// `parse_glsl` lets through to wgpu: wgpu validates each again, and runs its backend, on the
/// thread that creates it. `on_glsl_stack` runs inline there.
pub fn spawn_on_glsl_stack<T: Send + 'static>(
    name: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<T>> {
    std::thread::Builder::new()
        .name(name.into())
        .stack_size(GLSL_PARSE_STACK)
        .spawn(move || {
            ON_GLSL_STACK.with(|on| on.set(true));
            f()
        })
}

fn on_stack<T: Send>(stack: usize, f: impl FnOnce() -> T + Send) -> Result<T, String> {
    if ON_GLSL_STACK.with(Cell::get) {
        return Ok(f());
    }
    let run = || {
        ON_GLSL_STACK.with(|on| on.set(true));
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|payload| {
            (payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic without a message".into())
        })
    };
    let ran = std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .name("glsl-parse".into())
            .stack_size(stack)
            .spawn_scoped(scope, run);
        thread.map(|thread| thread.join().expect("the thread catches its panics"))
    });
    match ran {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(panic)) => panic!("{panic}"),
        Err(error) => Err(format!("no thread to parse the shader on: {error}")),
    }
}

/// `Frontend::parse` with `GLSL_NESTING_LIMIT`, on `on_glsl_stack` (where the caller is not on
/// it already): a shader nested up to the limit parses whatever stack the caller has, and one
/// nested deeper is refused with a diagnostic rather than overflowing it. Where the thread
/// cannot be started, the shader is refused too.
pub fn parse_glsl(options: &Options, source: &str) -> Result<Module, ParseErrors> {
    parse_on(GLSL_PARSE_STACK, options, source)
}

fn parse_on(stack: usize, options: &Options, source: &str) -> Result<Module, ParseErrors> {
    on_stack(stack, || {
        Frontend::default().parse_with_nesting_limit(options, source, GLSL_NESTING_LIMIT)
    })
    .unwrap_or_else(|reason| {
        Err(ParseErrors {
            errors: vec![Error {
                kind: ErrorKind::SemanticError(reason.into()),
                meta: naga::Span::default(),
            }],
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fragment(body: &str) -> String {
        format!("#version 450\nlayout(location = 0) out vec4 color;\nvoid main() {{ {body} }}\n")
    }

    /// Without a thread to parse on, the shader is refused, not parsed on the caller's stack.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn without_a_thread_the_shader_is_refused() {
        let options = Options::from(naga::ShaderStage::Fragment);
        let source = fragment("color = vec4(1.0);");
        assert!(parse_on(GLSL_PARSE_STACK, &options, &source).is_ok());
        // No address space holds this stack.
        let refused = parse_on(1 << 60, &options, &source).unwrap_err();
        let [error] = refused.errors.as_slice() else {
            panic!("{refused:?}");
        };
        assert!(
            matches!(&error.kind, ErrorKind::SemanticError(m) if m.starts_with("no thread")),
            "{error:?}"
        );
    }

    /// Work already on the stack parses there, without another thread.
    #[test]
    fn a_parse_on_the_stack_stays_on_its_thread() {
        let options = Options::from(naga::ShaderStage::Fragment);
        let source = fragment("color = vec4(1.0);");
        let outer = on_glsl_stack(|| {
            let thread = std::thread::current().id();
            // A stack no thread could have: only a parse on this thread succeeds.
            let module = parse_on(1 << 60, &options, &source);
            (thread == std::thread::current().id(), module.is_ok())
        });
        assert_eq!(outer, Ok((true, true)));
    }

    /// A thread `spawn_on_glsl_stack` starts is on the stack: work there runs inline.
    #[test]
    fn a_spawned_glsl_thread_runs_the_work_inline() {
        let inline = spawn_on_glsl_stack("glsl-test", || {
            let thread = std::thread::current().id();
            on_glsl_stack(|| thread == std::thread::current().id())
        })
        .unwrap()
        .join()
        .unwrap();
        assert_eq!(inline, Ok(true));
    }

    /// A panic in the work is the caller's panic, with its message.
    #[test]
    fn a_panic_on_the_stack_is_raised_on_the_caller() {
        let caught = std::panic::catch_unwind(|| on_glsl_stack(|| panic!("the work failed")));
        let payload = caught.unwrap_err();
        assert_eq!(
            payload.downcast_ref::<String>().map(String::as_str),
            Some("the work failed")
        );
    }
}
