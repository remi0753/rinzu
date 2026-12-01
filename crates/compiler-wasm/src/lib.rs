//! Browser entry points for the in-memory Rinzu compiler.
#![cfg(all(target_family = "wasm", target_os = "unknown"))]

mod input;
mod native;
mod wire;

use rinzu_compiler::{Diagnostic, SourceRange, compile_project_with_native};
use std::cell::RefCell;

#[derive(Default)]
struct Exchange {
    source: Vec<u8>,
    result: Vec<u8>,
}

thread_local! {
    static EXCHANGE: RefCell<Exchange> = RefCell::default();
}

// The caller writes into this buffer before calling compile. It stays owned by Wasm.
#[unsafe(no_mangle)]
pub extern "C" fn rinzu_source(length: u32) -> *mut u8 {
    EXCHANGE.with_borrow_mut(|exchange| {
        exchange.source.resize(length as usize, 0);
        exchange.source.as_mut_ptr()
    })
}

// The result is valid until the next compile. JavaScript copies it before reusing the instance.
#[unsafe(no_mangle)]
pub extern "C" fn rinzu_compile() -> u32 {
    let bytes = EXCHANGE.with_borrow_mut(|exchange| std::mem::take(&mut exchange.source));
    let result = match input::decode(&bytes) {
        Ok(project) => {
            let result = compile_project_with_native(project.entry, &project.files, BUILTINS)
                .and_then(|(syntax, ir)| {
                    let bindings = native::link(&project.native_wasm, &syntax, &ir)?;
                    wire::program(&ir, &bindings)
                });
            match result {
                Ok(program) => program,
                Err(errors) => wire::diagnostics(project.entry, &project.files, &errors),
            }
        }
        Err(errors) => wire::diagnostics("main.rinzu", &[], &errors),
    };
    EXCHANGE.with_borrow_mut(|exchange| {
        exchange.result = result;
        exchange.result.len() as u32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rinzu_result() -> *const u8 {
    EXCHANGE.with_borrow(|exchange| exchange.result.as_ptr())
}

const BUILTINS: &[&str] = &[
    "rinzu.bytes",
    "rinzu.core",
    "rinzu.error",
    "rinzu.future",
    "rinzu.list",
    "rinzu.map",
    "rinzu.shutdown",
    "rinzu.stdio",
    "rinzu.string",
    "rinzu.timer",
];

fn unsupported(range: SourceRange, message: &str) -> Diagnostic {
    Diagnostic::error(
        rinzu_compiler::DiagnosticCode::UnsupportedLanguageFeature,
        range,
        message,
        "use an operation supported by the playground",
    )
}
