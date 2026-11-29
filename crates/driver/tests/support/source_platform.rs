use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[path = "../../../../tests/support/native.rs"]
mod native;
#[path = "../../../../tests/support/process.rs"]
mod process;
// Integration targets use different subsets of the shared runners.
#[allow(unused_imports)]
pub use process::{bounded, bounded_tool};

pub fn success(output: &Output) {
    assert!(output.status.success(), "{output:?}");
}

pub fn clang() -> Command {
    native::clang()
}

pub fn link_static_aot_support(command: &mut Command) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    command
        .arg(manifest.join("../runtime/src/standalone_interrupt.c"))
        .arg("-I")
        .arg(manifest.join("../../include"));
    if cfg!(target_os = "linux") {
        command
            .arg(manifest.join("../runtime/src/arch/x86_64/continuation.S"))
            .args(["-fPIE", "-pie", "-Wl,-z,noexecstack", "-lm"]);
    }
}

#[allow(dead_code)]
pub fn link_static_aot(command: &mut Command) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    command
        .arg(manifest.join("src/aot/runtime.c"))
        .arg(manifest.join("src/aot/async_runtime.c"))
        .arg(manifest.join("src/aot/json_runtime.c"));
    link_static_aot_support(command);
}

fn app_imports(binary: &Path, name: &str) -> bool {
    use object::{Object, ObjectSymbol};
    let bytes = std::fs::read(binary.with_extension("o")).unwrap();
    let app = object::File::parse(bytes.as_slice()).unwrap();
    app.symbols().any(|symbol| {
        symbol.is_undefined()
            && symbol
                .name()
                .is_ok_and(|symbol| symbol.trim_start_matches('_') == name)
    })
}

pub fn link_aot_runtime(command: &mut Command, binary: &Path) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let uses_native = app_imports(binary, "rinzu_aot_native_api");
    command.arg(manifest.join("src/aot/runtime.c"));
    link_static_aot_support(command);
    if app_imports(binary, "rinzu_aot_run_async") || (uses_native && cfg!(target_os = "macos")) {
        command.arg(manifest.join("src/aot/async_runtime.c"));
    }
    if app_imports(binary, "rinzu_aot_json_operation") {
        command.arg(manifest.join("src/aot/json_runtime.c"));
    }
    if uses_native {
        command.arg(manifest.join("src/aot/native_runtime.c"));
        let runtime = manifest.join("../runtime");
        command
            .arg(runtime.join("src/callback_entry.c"))
            .arg(native::callback_template(&runtime));
        if cfg!(target_os = "linux") {
            command.args(["-D_GNU_SOURCE", "-lcrypto", "-ldl"]);
        } else {
            command
                .arg(runtime.join("src/owner_dispatcher.c"))
                .args(["-framework", "CoreFoundation"]);
        }
    }
}

#[allow(dead_code)]
pub fn native_probe_source(binary: &Path) -> String {
    let common = include_str!("../../src/aot/runtime.c");
    let native = include_str!("../../src/aot/native_runtime.c").replace(
        "#include \"../aot_source_native.c\"",
        include_str!("../../src/aot_source_native.c"),
    );
    let (common, async_source) = if app_imports(binary, "rinzu_aot_run_async") {
        let async_source = include_str!("../../src/aot/async_runtime.c").replace(
            "#include \"../aot_async_main.c\"",
            include_str!("../../src/aot_async_main.c"),
        );
        (common.to_owned(), async_source)
    } else {
        (
            common.replace(
                "#include \"../aot_sync_main.c\"",
                include_str!("../../src/aot_sync_main.c"),
            ),
            String::new(),
        )
    };
    format!("#define RINZU_AOT_NO_SUPPLANT 1\n{common}\n{async_source}\n{native}")
}

#[allow(dead_code)]
pub fn link_static_native_probe(command: &mut Command) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    command
        .arg("-iquote")
        .arg(manifest.join("src/aot"))
        .arg("-iquote")
        .arg(manifest.join("src"));
    link_static_aot_support(command);
}

pub fn sanitizer_command(binary: &Path) -> Command {
    let mut compiler = clang();
    compiler
        .args([
            "-std=c11",
            "-O1",
            "-g",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-pthread",
            "-fsanitize=address,undefined",
            "-fno-omit-frame-pointer",
        ])
        .arg(binary.with_extension("o"));
    link_aot_runtime(&mut compiler, binary);
    compiler
}

pub fn sanitize(binary: &Path) -> PathBuf {
    let sanitized = binary.with_file_name("source-sanitized");
    let mut compiler = sanitizer_command(binary);
    success(&bounded_tool(compiler.arg("-o").arg(&sanitized)));
    for extension in ["source-packages", "resources"] {
        if !binary.with_extension(extension).exists() {
            continue;
        }
        std::os::unix::fs::symlink(
            binary.with_extension(extension),
            sanitized.with_extension(extension),
        )
        .unwrap();
    }
    sanitized
}
#[cfg(target_os = "macos")]
pub fn sign(binary: &Path, root: &Path) {
    let entitlements = root.join("adhoc-sdk.plist");
    std::fs::write(&entitlements,"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>com.apple.security.cs.disable-library-validation</key><true/></dict></plist>").unwrap();
    success(
        &Command::new("codesign")
            .args([
                "--force",
                "--sign",
                "-",
                "--options",
                "runtime",
                "--entitlements",
            ])
            .arg(entitlements)
            .arg(binary)
            .output()
            .unwrap(),
    );
    success(
        &Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(binary)
            .output()
            .unwrap(),
    );
    let output = Command::new("codesign")
        .args(["-d", "--entitlements", "-"])
        .arg(binary)
        .output()
        .unwrap();
    success(&output);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        !text.contains("allow-jit") && !text.contains("allow-unsigned-executable-memory"),
        "{text}"
    );
}

#[allow(dead_code)]
pub fn copy_fixture(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if ["build", ".rinzu"].contains(&entry.file_name().to_str().unwrap_or("")) {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_fixture(&entry.path(), &to.join(entry.file_name()));
        } else {
            std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}

#[allow(dead_code)]
pub fn stage_fixture(scratch: &Path, relative: impl AsRef<Path>) -> PathBuf {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let relative = relative.as_ref();
    let target = scratch.join(relative);
    copy_fixture(&workspace.join(relative), &target);
    target
}

#[allow(dead_code)]
pub fn ordinary_import(root: &Path) -> PathBuf {
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/programs/source-callback");
    let app = root.join("app");
    copy_fixture(&source, &app);
    app
}
