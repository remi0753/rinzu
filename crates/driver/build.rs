use sha2::{Digest, Sha256};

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
    println!("cargo:rerun-if-changed=src/aot/json_runtime.c");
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
        "stdio.c",
        "sync_main.c",
        "transition.c",
        "typed_worker.c",
        "userdata.c",
        "value_ops.c",
    ] {
        println!("cargo:rerun-if-changed=src/aot_{fragment}");
    }
    for source in ["display.c", "standalone_interrupt.c", "stdio.c"] {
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
        .file("../runtime/src/standalone_interrupt.c")
        .flag("-std=c11")
        .pic(true)
        .debug(false)
        .opt_level(2)
        .warnings_into_errors(true);
    if target == "aarch64-apple-darwin" {
        compiler.flag("-mmacosx-version-min=11.0");
    } else {
        let continuation = "../runtime/src/arch/x86_64/continuation.S";
        println!("cargo:rerun-if-changed={continuation}");
        compiler
            .define("_GNU_SOURCE", None)
            .flag("-ffunction-sections")
            .flag("-fdata-sections")
            .file(continuation);
    }
    // This archive defines the application's main. Ship it with the driver
    // without passing it to the driver's own linker.
    compiler.compile("rinzu_aot");
    let archive = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"))
        .join("librinzu_aot.a");
    let bytes = std::fs::read(archive).expect("read AOT runtime archive");
    println!(
        "cargo:rustc-env=RINZU_AOT_ARCHIVE_SHA256={:x}",
        Sha256::digest(bytes)
    );
}
