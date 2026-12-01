use sha2::{Digest, Sha256};

mod build_wasm;

fn main() {
    let target = std::env::var("TARGET").expect("Cargo target");
    if !matches!(
        target.as_str(),
        "aarch64-apple-darwin" | "x86_64-unknown-linux-gnu"
    ) {
        return;
    }
    println!("cargo:rerun-if-changed=../../include/rinzu");
    println!("cargo:rerun-if-changed=src/aot/app.h");
    println!("cargo:rerun-if-changed=src/aot/data_ops.h");
    println!("cargo:rerun-if-changed=src/aot/runtime.h");
    println!("cargo:rerun-if-changed=src/aot/runtime.c");
    println!("cargo:rerun-if-changed=src/aot/async_runtime.c");
    println!("cargo:rerun-if-changed=src/aot/async_state.h");
    println!("cargo:rerun-if-changed=src/aot/jit_options.h");
    println!("cargo:rerun-if-changed=src/aot/jit_runtime.c");
    println!("cargo:rerun-if-changed=src/aot/json_runtime.c");
    println!("cargo:rerun-if-changed=src/aot/native_runtime.c");
    println!("cargo:rerun-if-changed=src/aot/native_tables.h");
    println!("cargo:rerun-if-changed=src/aot/preparation_probe.h");
    for fragment in [
        "arguments.c",
        "async_main.c",
        "collections.c",
        "context.h",
        "control.c",
        "data.c",
        "error_trace.c",
        "errors.c",
        "json.c",
        "report.c",
        "return.c",
        "safepoint.c",
        "source_async.c",
        "source_native.c",
        "source_package.c",
        "stdio.c",
        "supplant.c",
        "sync_main.c",
        "transition.c",
        "typed_worker.c",
        "userdata.c",
        "value_ops.c",
    ] {
        println!("cargo:rerun-if-changed=src/aot_{fragment}");
    }
    for source in [
        "callback_entry.c",
        "display.c",
        "standalone_interrupt.c",
        "stdio.c",
    ] {
        println!("cargo:rerun-if-changed=../runtime/src/{source}");
    }
    for variable in ["CC", "AR", "CFLAGS", "ARFLAGS"] {
        println!("cargo:rerun-if-env-changed={variable}");
        println!("cargo:rerun-if-env-changed=TARGET_{variable}");
        println!("cargo:rerun-if-env-changed={variable}_{target}");
        println!(
            "cargo:rerun-if-env-changed={variable}_{}",
            target.replace('-', "_")
        );
    }
    println!("cargo:rerun-if-env-changed=SDKROOT");
    let mut compiler = cc::Build::new();
    compiler
        .cargo_metadata(false)
        .include("../../include")
        .file("src/aot/runtime.c")
        .file("src/aot/async_runtime.c")
        .file("src/aot/json_runtime.c")
        .file("src/aot/native_runtime.c")
        .file("../runtime/src/callback_entry.c")
        .file("../runtime/src/standalone_interrupt.c")
        .flag("-std=c11")
        .pic(true)
        .debug(false)
        .opt_level(2)
        .warnings_into_errors(true);
    let callback_template = if target == "aarch64-apple-darwin" {
        compiler.flag("-mmacosx-version-min=11.0");
        let dispatcher = "../runtime/src/owner_dispatcher.c";
        println!("cargo:rerun-if-changed={dispatcher}");
        compiler.file(dispatcher);
        "../runtime/src/callback_template.S"
    } else {
        let continuation = "../runtime/src/arch/x86_64/continuation.S";
        println!("cargo:rerun-if-changed={continuation}");
        compiler
            .define("_GNU_SOURCE", None)
            .flag("-ffunction-sections")
            .flag("-fdata-sections")
            .file(continuation);
        "../runtime/src/arch/x86_64/callback_template.S"
    };
    println!("cargo:rerun-if-changed={callback_template}");
    compiler.file(callback_template);
    // This archive defines the application's main. Ship it with the driver
    // without passing it to the driver's own linker.
    compiler.compile("rinzu_aot");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let archive = out.join("librinzu_aot.a");
    let bytes = std::fs::read(archive).expect("read AOT runtime archive");
    println!(
        "cargo:rustc-env=RINZU_AOT_ARCHIVE_SHA256={:x}",
        Sha256::digest(bytes)
    );
    build_wasm::compile(&target, &out);

    // JIT loads per-run copies of this image. Its only app-specific input is
    // the relocated in-memory descriptor, published before the entry call.
    compiler.define("RINZU_PRECOMPILED_JIT", None);
    build_jit_runtime(&compiler, &target, &out, "rinzu_jit_runtime");
    if target == "aarch64-apple-darwin" {
        compiler
            .define("RINZU_AOT_PREPARATION_TESTING", None)
            .define("RINZU_DISPATCHER_TESTING", None);
        build_jit_runtime(&compiler, &target, &out, "rinzu_jit_probe");
    }
}

fn build_jit_runtime(compiler: &cc::Build, target: &str, out: &std::path::Path, name: &str) {
    compiler.compile(name);
    let members = out.join(format!("lib{name}.a"));
    let mut link = compiler.get_compiler().to_command();
    if target == "aarch64-apple-darwin" {
        link.args(["-dynamiclib", "-Wl,-all_load"])
            .arg(&members)
            .args(["-framework", "CoreFoundation"]);
    } else {
        link.args(["-shared", "-Wl,-z,defs", "-Wl,--whole-archive"])
            .arg(&members)
            .args([
                "-Wl,--no-whole-archive",
                "-lcrypto",
                "-ldl",
                "-lm",
                "-pthread",
            ]);
    }
    let image = out.join(name);
    let output = link
        .arg("-o")
        .arg(image)
        .output()
        .expect("link JIT runtime");
    assert!(
        output.status.success(),
        "link JIT runtime: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
