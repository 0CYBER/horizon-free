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
        let mut module =
            Frontend::default().parse_with_nesting_limit(options, source, GLSL_NESTING_LIMIT)?;
        order_functions_for_validation(&mut module);
        Ok(module)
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

/// Naga's GLSL frontend appends forward-declared prototypes into `module.functions`
/// at declaration time and later overwrites them in place when the definition is
/// parsed. If the definition calls a helper defined after the prototype, the caller
/// ends up at a lower handle index than its callee, which naga's validator rejects.
/// Reorder `module.functions` topologically (callees before callers) when needed;
/// cyclic call graphs are left untouched so validation reports them.
fn order_functions_for_validation(module: &mut Module) {
    let len = module.functions.len();
    if len <= 1 {
        return;
    }
    let deps: Vec<Vec<usize>> = module
        .functions
        .iter()
        .map(|(_, func)| function_callees(func))
        .collect();
    if !deps
        .iter()
        .enumerate()
        .any(|(caller, callees)| callees.iter().any(|&callee| callee >= caller))
    {
        return;
    }
    let mut state = vec![0u8; len];
    let mut order = Vec::with_capacity(len);
    let mut stack = Vec::new();
    for start in 0..len {
        if state[start] != 0 {
            continue;
        }
        state[start] = 1;
        stack.push((start, 0usize));
        while let Some((node, next)) = stack.last_mut() {
            let node = *node;
            if *next < deps[node].len() {
                let callee = deps[node][*next];
                *next += 1;
                match state[callee] {
                    0 => {
                        state[callee] = 1;
                        stack.push((callee, 0));
                    }
                    // Cycle (recursive or mutually recursive function): keep original
                    // order so naga's validator rejects it.
                    1 => return,
                    _ => {}
                }
            } else {
                state[node] = 2;
                order.push(node);
                stack.pop();
            }
        }
    }
    let spans: Vec<naga::Span> = module
        .functions
        .iter()
        .map(|(handle, _)| module.functions.get_span(handle))
        .collect();
    let mut old_arena = std::mem::take(&mut module.functions);
    let mut old: Vec<Option<naga::Function>> = old_arena
        .iter_mut()
        .map(|(_, func)| Some(std::mem::take(func)))
        .collect();
    let mut remap: Vec<Option<naga::Handle<naga::Function>>> = vec![None; len];
    for old_idx in order {
        let func = old[old_idx].take().expect("every function visited once");
        remap[old_idx] = Some(module.functions.append(func, spans[old_idx]));
    }
    let map_handle = |handle: &mut naga::Handle<naga::Function>| {
        *handle = remap[handle.index()].expect("mapped function handle");
    };
    for (_, func) in module.functions.iter_mut() {
        remap_function_handles(func, &map_handle);
    }
    for entry in &mut module.entry_points {
        remap_function_handles(&mut entry.function, &map_handle);
    }
    if let Some(comments) = module.doc_comments.as_mut() {
        let old_comments = std::mem::take(&mut comments.functions);
        for (handle, text) in old_comments {
            if let Some(new_handle) = remap.get(handle.index()).copied().flatten() {
                comments.functions.insert(new_handle, text);
            }
        }
    }
}

fn function_callees(func: &naga::Function) -> Vec<usize> {
    let mut out = Vec::new();
    let mut push = |handle: naga::Handle<naga::Function>| {
        let idx = handle.index();
        if !out.contains(&idx) {
            out.push(idx);
        }
    };
    for (_, expr) in func.expressions.iter() {
        if let naga::Expression::CallResult(callee) = *expr {
            push(callee);
        }
    }
    collect_block_callees(&func.body, &mut push);
    out
}

fn collect_block_callees(block: &naga::Block, push: &mut impl FnMut(naga::Handle<naga::Function>)) {
    for stmt in block {
        match stmt {
            naga::Statement::Call { function, .. } => push(*function),
            naga::Statement::Block(inner) => collect_block_callees(inner, push),
            naga::Statement::If { accept, reject, .. } => {
                collect_block_callees(accept, push);
                collect_block_callees(reject, push);
            }
            naga::Statement::Switch { cases, .. } => {
                for case in cases {
                    collect_block_callees(&case.body, push);
                }
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                collect_block_callees(body, push);
                collect_block_callees(continuing, push);
            }
            _ => {}
        }
    }
}

fn remap_function_handles(
    func: &mut naga::Function,
    map_handle: &impl Fn(&mut naga::Handle<naga::Function>),
) {
    for (_, expr) in func.expressions.iter_mut() {
        if let naga::Expression::CallResult(callee) = expr {
            map_handle(callee);
        }
    }
    remap_block_handles(&mut func.body, map_handle);
}

fn remap_block_handles(
    block: &mut naga::Block,
    map_handle: &impl Fn(&mut naga::Handle<naga::Function>),
) {
    for stmt in block.iter_mut() {
        match stmt {
            naga::Statement::Call { function, .. } => map_handle(function),
            naga::Statement::Block(inner) => remap_block_handles(inner, map_handle),
            naga::Statement::If { accept, reject, .. } => {
                remap_block_handles(accept, map_handle);
                remap_block_handles(reject, map_handle);
            }
            naga::Statement::Switch { cases, .. } => {
                for case in cases {
                    remap_block_handles(&mut case.body, map_handle);
                }
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                remap_block_handles(body, map_handle);
                remap_block_handles(continuing, map_handle);
            }
            _ => {}
        }
    }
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

    /// A forward-declared function defined after a helper it calls must still validate.
    #[test]
    fn forward_declared_function_calling_later_helper_validates() {
        let source = "#version 450 core\n\
            float foo(float x);\n\
            float bar(float x) { return x * 2.0; }\n\
            float foo(float x) { return bar(x) + 1.0; }\n\
            layout(location = 0) out vec4 color;\n\
            void main() { color = vec4(foo(1.0), 0.0, 0.0, 1.0); }\n";
        let options = Options::from(naga::ShaderStage::Fragment);
        let module = parse_glsl(&options, source).expect("parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("validate");
    }

    /// A chain of forward-declared functions across nested control flow validates.
    #[test]
    fn forward_declared_chain_in_control_flow_validates() {
        let source = "#version 450 core\n\
            float a(float x);\n\
            float b(float x);\n\
            float c(float x) { return x + 3.0; }\n\
            float b(float x) { if (x > 0.0) { return c(x); } else { return 0.0; } }\n\
            float a(float x) { float s = 0.0; for (int i = 0; i < 2; i++) { s += b(x); } return s; }\n\
            layout(location = 0) out vec4 color;\n\
            void main() { color = vec4(a(1.0), 0.0, 0.0, 1.0); }\n";
        let options = Options::from(naga::ShaderStage::Fragment);
        let module = parse_glsl(&options, source).expect("parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("validate");
    }

    /// Direct and mutual recursion stay rejected by validation instead of looping.
    #[test]
    fn recursive_forward_declarations_are_still_rejected_by_validation() {
        let direct = "#version 450 core\n\
            int f(int n);\n\
            int f(int n) { return f(n); }\n\
            layout(location = 0) out vec4 color;\n\
            void main() { color = vec4(float(f(1)), 0.0, 0.0, 1.0); }\n";
        let mutual = "#version 450 core\n\
            int a(int n);\n\
            int b(int n) { return a(n); }\n\
            int a(int n) { return b(n); }\n\
            layout(location = 0) out vec4 color;\n\
            void main() { color = vec4(float(a(1)), 0.0, 0.0, 1.0); }\n";
        let options = Options::from(naga::ShaderStage::Fragment);
        for source in [direct, mutual] {
            let module = parse_glsl(&options, source).expect("parse");
            assert!(
                naga::valid::Validator::new(
                    naga::valid::ValidationFlags::all(),
                    naga::valid::Capabilities::all(),
                )
                .validate(&module)
                .is_err(),
                "expected recursion to fail validation"
            );
        }
    }

    /// Already-ordered functions keep their existing handle indices untouched.
    #[test]
    fn already_ordered_functions_keep_handle_indices() {
        let source = "#version 450 core\n\
            float first_fn(float x) { return x * 2.0; }\n\
            float second_fn(float x) { return first_fn(x) + 1.0; }\n\
            layout(location = 0) out vec4 color;\n\
            void main() { color = vec4(second_fn(1.0), 0.0, 0.0, 1.0); }\n";
        let options = Options::from(naga::ShaderStage::Fragment);
        let module = parse_glsl(&options, source).expect("parse");
        let names: Vec<_> = module
            .functions
            .iter()
            .map(|(_, f)| f.name.as_deref())
            .collect();
        assert_eq!(
            names,
            vec![Some("first_fn"), Some("second_fn"), Some("main")]
        );
    }
}
