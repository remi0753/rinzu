use std::path::Path;

pub fn compile(target: &str, out: &Path) {
    println!("cargo:rerun-if-changed=vendor/wamr");
    println!("cargo:rerun-if-changed=src/native_wasm.c");
    println!("cargo:rerun-if-changed=src/native_wasm.h");
    println!("cargo:rerun-if-changed=src/native_wasm_invoke.S");
    let core = Path::new("vendor/wamr/core");
    let platform = core.join("shared/platform");
    let mut cc = cc::Build::new();
    cc.cargo_metadata(false)
        .include("../../include")
        .file("src/native_wasm.c")
        .file("src/native_wasm_invoke.S")
        .flag("-std=gnu11")
        .flag("-fvisibility=hidden")
        .warnings(false)
        .pic(true)
        .debug(false)
        .opt_level(2)
        .define("WASM_RUNTIME_API_EXTERN", Some(""))
        .define("WASM_ENABLE_INTERP", "1")
        .define("WASM_ENABLE_BULK_MEMORY", "1")
        .define("WASM_ENABLE_REF_TYPES", "1")
        .define("WASM_ENABLE_INSTRUCTION_METERING", "1")
        .define("WASM_ENABLE_LOG", "0")
        .define("WASM_ENABLE_SHRUNK_MEMORY", "0")
        .define("WASM_DISABLE_HW_BOUND_CHECK", "1")
        .define("WASM_DISABLE_STACK_HW_BOUND_CHECK", "1")
        .define("invokeNative", "rinzu_wasm_invoke_native")
        .define("BH_MALLOC", "wasm_runtime_malloc")
        .define("BH_FREE", "wasm_runtime_free");
    for directory in [
        "iwasm/common",
        "iwasm/include",
        "iwasm/interpreter",
        "shared/mem-alloc",
        "shared/platform/include",
        "shared/utils",
    ] {
        cc.include(core.join(directory));
    }
    for path in [
        "iwasm/common/wasm_c_api.c",
        "iwasm/common/wasm_exec_env.c",
        "iwasm/common/wasm_loader_common.c",
        "iwasm/common/wasm_memory.c",
        "iwasm/common/wasm_native.c",
        "iwasm/common/wasm_runtime_common.c",
        "iwasm/interpreter/wasm_interp_classic.c",
        "iwasm/interpreter/wasm_loader.c",
        "iwasm/interpreter/wasm_runtime.c",
        "shared/mem-alloc/mem_alloc.c",
        "shared/mem-alloc/ems/ems_alloc.c",
        "shared/mem-alloc/ems/ems_gc.c",
        "shared/mem-alloc/ems/ems_hmu.c",
        "shared/mem-alloc/ems/ems_kfc.c",
        "shared/platform/common/posix/posix_blocking_op.c",
        "shared/platform/common/posix/posix_malloc.c",
        "shared/platform/common/posix/posix_memmap.c",
        "shared/platform/common/posix/posix_sleep.c",
        "shared/platform/common/posix/posix_thread.c",
        "shared/platform/common/posix/posix_time.c",
        "shared/utils/bh_assert.c",
        "shared/utils/bh_bitmap.c",
        "shared/utils/bh_common.c",
        "shared/utils/bh_hashmap.c",
        "shared/utils/bh_leb128.c",
        "shared/utils/bh_list.c",
        "shared/utils/bh_log.c",
        "shared/utils/bh_queue.c",
        "shared/utils/bh_vector.c",
        "shared/utils/runtime_timer.c",
    ] {
        cc.file(core.join(path));
    }
    let macos = target == "aarch64-apple-darwin";
    let platform_name = if macos {
        cc.define("BH_PLATFORM_DARWIN", None)
            .define("WASM_HAVE_MREMAP", "0")
            .flag("-mmacosx-version-min=11.0")
            .file(platform.join("common/memory/mremap.c"));
        "darwin"
    } else {
        cc.define("BH_PLATFORM_LINUX", None)
            .define("WASM_HAVE_MREMAP", "1")
            .define("_GNU_SOURCE", None);
        "linux"
    };
    cc.include(platform.join(platform_name))
        .file(platform.join(platform_name).join("platform_init.c"));

    let objects = cc.compile_intermediates();
    let mut linker = cc.get_compiler().to_command();
    linker.args(["-r", "-nostdlib"]);
    if macos {
        // The final provider must still resolve the two private bridge symbols.
        linker.arg("-Wl,-keep_private_externs");
    } else {
        linker.arg("-no-pie");
    }
    let result = linker
        .args(objects)
        .arg("-o")
        .arg(out.join("rinzu-wasm-runtime.o"))
        .output()
        .expect("link Wasm runtime");
    assert!(
        result.status.success(),
        "link Wasm runtime: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}
