#!/usr/bin/env python3
"""C/Objective-C quality checks and clangd compilation contexts (stdlib only)."""

import argparse
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parent.parent
DATABASE = (
    ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "native-quality"
).resolve()
LLVM_MAJOR = 21
EXTENSIONS = {".c", ".h", ".m", ".cpp", ".mm"}
POLL_MARKERS = {
    "CURRENT_ASYNC_HELPERS": "RINZU_TOOLING_POLL_ASYNC_HELPERS",
    "CURRENT_POLL_BODY": "RINZU_TOOLING_POLL_BODY",
}
AOT_UNITS = ("runtime.c", "async_runtime.c", "native_runtime.c", "json_runtime.c")
MACOS_ONLY = (
    "crates/driver/src/aot_supplant.c",
    "crates/driver/tests/fixtures/native_capsule_sdk",
    "crates/driver/tests/fixtures/native_dispatcher_sdk",
    "crates/driver/tests/fixtures/native_foreign_sdk",
    "crates/driver/tests/fixtures/native_performance_sdk",
    "crates/driver/tests/fixtures/native_supplant_sdk",
    "crates/driver/tests/fixtures/native_termination_sdk",
    "crates/driver/tests/fixtures/native_thread_sdk",
    "crates/runtime/src/owner_dispatcher.c",
    "crates/runtime/tests/fixtures/activity_clock.c",
    "crates/runtime/tests/fixtures/owner_dispatcher.c",
    "sdk/io/native/src/file_metadata_macos.h",
    "sdk/io/tests/whole_file.c",
    "sdk/socket/native/src/readiness_macos.h",
    "sdk/socket/bench/observer.c",
    "sdk/socket/tests/boundaries.c",
    "sdk/socket/tests/lookup.c",
    "sdk/socket/tests/wake-coalescing.c",
    "tests/fixtures/programs/source-callback",
)
LINUX_ONLY = (
    "crates/runtime/src/platform/linux",
    "include/rinzu/arch/x86_64",
    "include/rinzu/elf_image.h",
    "sdk/io/native/src/file_metadata_linux.h",
    "sdk/socket/native/src/readiness_linux.h",
)


def run(arguments, **options):
    return subprocess.run(arguments, cwd=ROOT, check=True, **options)


def tool(name):
    override = os.environ.get("RINZU_" + name.upper().replace("-", "_"))
    candidates = (
        [override]
        if override
        else [
            f"/opt/homebrew/opt/llvm@{LLVM_MAJOR}/bin/{name}",
            f"/usr/local/opt/llvm@{LLVM_MAJOR}/bin/{name}",
            shutil.which(f"{name}-{LLVM_MAJOR}"),
            shutil.which(name),
        ]
    )
    failures = []
    for candidate in filter(None, candidates):
        if not Path(candidate).is_file():
            continue
        result = subprocess.run(
            [candidate, "--version"], capture_output=True, text=True
        )
        version = result.stdout + result.stderr
        if result.returncode == 0 and re.search(rf"version {LLVM_MAJOR}\.", version):
            return str(Path(candidate).resolve())
        failures.append(version.strip())
    detail = "\n".join(failures)
    raise RuntimeError(
        f"{name} {LLVM_MAJOR} is required (macOS: brew install llvm@{LLVM_MAJOR}). "
        f"Set RINZU_{name.upper().replace('-', '_')} to its executable.\n{detail}"
    )


def native_files():
    result = run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        capture_output=True,
    )
    return sorted(
        {
            ROOT / os.fsdecode(path)
            for path in result.stdout.split(b"\0")
            if path
            and Path(os.fsdecode(path)).suffix in EXTENSIONS
            and not Path(os.fsdecode(path)).is_relative_to("include/rinzu/vendor")
            and not Path(os.fsdecode(path)).is_relative_to("crates/driver/vendor")
            and (ROOT / os.fsdecode(path)).is_file()
        }
    )


def compilation_files(target):
    macos = target == "aarch64-apple-darwin"
    excluded = LINUX_ONLY if macos else MACOS_ONLY
    return [
        file
        for file in native_files()
        if (macos or file.suffix not in {".m", ".mm"})
        and not any(file.is_relative_to(ROOT / path) for path in excluded)
    ]


def included_header_contexts(target):
    """Private SDK fragments are parsed after their real include predecessors."""
    platform = "macos" if target == "aarch64-apple-darwin" else "linux"
    io = ROOT / "sdk/io/native/src"
    socket = ROOT / "sdk/socket/native/src"
    metadata = io / f"file_metadata_{platform}.h"
    readiness = socket / f"readiness_{platform}.h"
    contexts = {
        io / "file_metadata.h": (io / "whole_file.c", metadata, io / "file_metadata.h"),
        metadata: (io / "whole_file.c", metadata),
        readiness: (socket / "socket.c", readiness),
    }

    aot = ROOT / "crates/driver/src/aot"
    common = aot / "runtime.c"
    async_runtime = aot / "async_runtime.c"
    native = aot / "native_runtime.c"
    context_flags = {}

    def include(consumer, *fragments):
        for fragment in fragments:
            contexts[aot.parent / fragment] = (consumer, aot.parent / fragment)

    include(
        common,
        "aot_arguments.c",
        "aot_collections.c",
        "aot_control.c",
        "aot_data.c",
        "aot_error_trace.c",
        "aot_errors.c",
        "aot_report.c",
        "aot_return.c",
        "aot_safepoint.c",
        "aot_stdio.c",
        "aot_sync_main.c",
        "aot_transition.c",
        "aot_userdata.c",
        "aot_value_ops.c",
    )
    include(
        async_runtime, "aot_async_main.c", "aot_source_async.c", "aot_typed_worker.c"
    )
    include(native, "aot_source_native.c", "aot_source_package.c", "aot_supplant.c")
    include(aot / "json_runtime.c", "aot_json.c")
    runtime_header = aot / "runtime.h"
    contexts.update(
        {
            runtime_header: (common, runtime_header),
            aot / "app.h": (common, runtime_header, aot / "app.h"),
            aot / "data_ops.h": (common, runtime_header, aot / "data_ops.h"),
            aot.parent
            / "aot_context.h": (
                common,
                runtime_header,
                aot.parent / "aot_context.h",
            ),
            aot
            / "async_state.h": (
                async_runtime,
                aot.parent / "aot_source_async.c",
                aot / "async_state.h",
            ),
            aot
            / "native_tables.h": (
                native,
                aot.parent / "aot_source_native.c",
                aot / "native_tables.h",
            ),
            aot / "jit_runtime.c": (common, aot / "jit_runtime.c"),
            aot / "jit_options.h": (common, runtime_header, aot / "jit_options.h"),
            aot
            / "preparation_probe.h": (
                common,
                runtime_header,
                aot / "preparation_probe.h",
            ),
        }
    )
    for file in (aot / "jit_runtime.c", aot / "jit_options.h"):
        context_flags[file] = ["-DRINZU_PRECOMPILED_JIT=1"]
    context_flags[aot / "preparation_probe.h"] = ["-DRINZU_AOT_PREPARATION_TESTING=1"]
    return contexts, context_flags


def prefix_before_include(file, included):
    source = file.read_text()
    match = re.search(
        r'^[ \t]*#include "'
        + r'(?:[^"\n]*/)?'
        + re.escape(included.name)
        + r'"[ \t]*$',
        source,
        flags=re.MULTILINE,
    )
    if not match:
        raise RuntimeError(f"no include of {included} in {file}")
    prefix = source[: match.start()]
    depth = 0
    for directive in re.findall(
        r"^[ \t]*#[ \t]*(if|ifdef|ifndef|endif)\b", prefix, flags=re.MULTILINE
    ):
        depth += -1 if directive == "endif" else 1
    return prefix + "\n" + "#endif\n" * depth


def selected_files(paths, files=None):
    if files is None:
        files = native_files()
    if not paths:
        return files
    selected = set()
    for argument in paths:
        path = Path(argument).resolve()
        matching = [file for file in files if file == path or path in file.parents]
        if not matching:
            raise RuntimeError(
                f"no repository C/header/Objective-C files at {argument}"
            )
        selected.update(matching)
    return sorted(selected)


def format_files(paths, write=False):
    files = selected_files(paths)
    run(
        [
            tool("clang-format"),
            "--style=file",
            "--fallback-style=none",
            *(["-i"] if write else ["--dry-run", "--Werror"]),
            *map(str, files),
        ]
    )
    print(
        f"C format {'written' if write else 'passed'}: {len(files)} files", flush=True
    )


def fragment_match(template, source):
    """Locate a real generated fragment, retaining the generator's substitutions."""
    parts = re.split(r"/\* (" + "|".join(POLL_MARKERS) + r") \*/", template)
    expression = re.escape(parts[0])
    for marker, text in zip(parts[1::2], parts[2::2]):
        expression += rf"(?P<{marker}>.*?)" + re.escape(text)
    return re.search(expression, source, flags=re.DOTALL)


def entry(file, flags, compiler="clang"):
    return {
        "directory": str(ROOT),
        "file": str(file),
        "arguments": [compiler, *flags, "-c", str(file)],
    }


def compilation_database(driver=None):
    DATABASE.mkdir(parents=True, exist_ok=True)
    command = (
        [str(driver.resolve())]
        if driver
        else ["cargo", "run", "--quiet", "--package", "rinzu-driver", "--"]
    )
    run([*command, "native-quality-sources", str(DATABASE)])
    toolchain = json.loads((DATABASE / "toolchain.json").read_text())
    compiler = toolchain["compiler"]
    target = toolchain["target"]
    flags = [
        *toolchain["arguments"],
        "-std=c11",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-Wno-unused-function",
        "-pthread",
        "-I",
        str(ROOT / "include"),
    ]
    sdl_arguments = toolchain["sdl2"]
    sdl_flags = []
    for option, value in zip(sdl_arguments[::2], sdl_arguments[1::2]):
        if option in {"-I", "-D", "-F"}:
            sdl_flags.extend([option, value])
    files = compilation_files(target)
    included_headers, context_flags = included_header_contexts(target)
    poll_fixture = ROOT / "crates/driver/tests/fixtures/poll_state_matrix.c"
    poll_unit = DATABASE / poll_fixture.name
    commands, units, contexts = [], [], {}
    for file in files:
        if file == poll_fixture or file in included_headers:
            continue
        extra = ["-I", str(file.parent)]
        if file.suffix == ".cpp" and (
            '"llvm/' in file.read_text() or file.name == "closed.cpp"
        ):
            llvm_config = Path(tool("clang")).parent / "llvm-config"
            llvm_include = run(
                [str(llvm_config), "--includedir"], capture_output=True, text=True
            ).stdout.strip()
            extra += ["-isystem", llvm_include]
        # Source SDK compilation contexts follow manifest include directories.
        # Test translation units inherit their enclosing SDK's context too.
        for parent in file.parents:
            manifest = parent / "rinzu.toml"
            if manifest.is_file():
                inputs = tomllib.loads(manifest.read_text()).get("native", {})
                platform = "macos" if target == "aarch64-apple-darwin" else "linux"
                platform_inputs = inputs.get("platform", {}).get(platform, {})
                for directory in inputs.get("include-dirs", []) + platform_inputs.get(
                    "include-dirs", []
                ):
                    extra += ["-I", str(parent / directory)]
                break
        if "sdl2" in file.parts:
            extra += sdl_flags + ["-I", str(ROOT / "sdk/sdl2/native/include")]
        if file.suffix in {".m", ".mm"}:
            extra += ["-fobjc-arc"]
        if file.suffix == ".h":
            extra += ["-x", "c-header"]
        if file.name in {
            "owner_dispatcher.c",
            "foreign_queue.c",
            "native_diagnostics.c",
        }:
            extra += ["-DRINZU_DISPATCHER_TESTING"]
        if file.name in {"callback_entry.c", "callback_frame.c", "foreign_callback.c"}:
            extra += ["-DRINZU_CALLBACK_TESTING"]
        if file.name == "native_diagnostics.c":
            extra += ["-DRINZU_ACTIVITY_TESTING"]
        if file.name in {"storage.c", "storage.h"}:
            extra += [
                "-include",
                str(ROOT / "crates/driver/tests/fixtures/native_record_sdk/api.h"),
            ]
            if file.suffix == ".c":
                extra += [
                    "-include",
                    str(ROOT / "crates/driver/tests/fixtures/native_record_sdk/api.c"),
                ]
        if file.name == "native_abi_aot.c":
            extra += ["-include", str(file.parent / "native_abi.c")]
        if file == ROOT / "crates/driver/src/native_wasm.c":
            extra += ["-I", str(ROOT / "crates/driver/vendor/wamr/core/iwasm/include")]
        if file.relative_to(ROOT).as_posix() == "sdk/socket/tests/accounting-check.h":
            extra += ["-include", str(ROOT / "sdk/socket/native/src/socket.c")]
        if (
            file.relative_to(ROOT).as_posix()
            == "include/rinzu/arch/x86_64/continuation.h"
        ):
            extra += ["-include", str(ROOT / "include/rinzu/continuation.h")]
        language_flags = (
            [flag for flag in flags if flag != "-std=c11"] + ["-std=c++17"]
            if file.suffix in {".cpp", ".mm"}
            else flags
        )
        commands.append(entry(file, language_flags + extra, compiler))
        units.append(str(file))

    by_file = {command["file"]: command for command in commands}
    for file, chain in included_headers.items():
        if file not in files:
            continue
        directory = DATABASE / "contexts" / file.relative_to(ROOT)
        directory.mkdir(parents=True, exist_ok=True)
        prefix = directory / "prefix.h"
        prefix.write_text(
            "\n".join(
                prefix_before_include(parent, child)
                for parent, child in zip(chain, chain[1:])
            )
        )
        consumer = chain[0]
        consumer_flags = by_file[str(consumer)]["arguments"][1:-2]
        commands.append(
            entry(
                file,
                consumer_flags
                + context_flags.get(file, [])
                + [
                    option
                    for directory in dict.fromkeys(
                        ancestor.parent for ancestor in chain
                    )
                    for option in ("-iquote", str(directory))
                ]
                + [
                    "-x",
                    "c-header" if file.suffix == ".h" else "c",
                    "-include",
                    str(prefix),
                    "-Wno-undefined-internal",
                    "-Wno-unused-variable",
                ],
                compiler,
            )
        )
        contexts[str(file)] = [str(consumer)]

    # Check the fixed AOT translation units in their shared-image mode as well.
    aot = ROOT / "crates/driver/src/aot"
    for name in AOT_UNITS:
        source = aot / name
        unit = DATABASE / f"jit-{name}"
        unit.write_text(f'#define RINZU_PRECOMPILED_JIT 1\n#include "{source}"\n')
        commands.append(entry(unit, flags, compiler))
        units.append(str(unit))
        contexts.setdefault(str(source), [str(source)]).append(str(unit))
        for consumers in contexts.values():
            if str(source) in consumers and str(unit) not in consumers:
                consumers.append(str(unit))

    common = aot / "runtime.c"
    probe = DATABASE / "probe-runtime.c"
    probe.write_text(f'#define RINZU_AOT_PREPARATION_TESTING 1\n#include "{common}"\n')
    commands.append(entry(probe, flags, compiler))
    units.append(str(probe))
    for name in ("jit_runtime.c", "jit_options.h"):
        contexts[str(aot / name)] = [str(DATABASE / "jit-runtime.c")]
    contexts[str(aot / "preparation_probe.h")] = [str(probe)]

    # clangd resolves the selected poll code in its model context.
    match = fragment_match(poll_fixture.read_text(), poll_unit.read_text())
    if not match:
        raise RuntimeError(f"missing poll model context for {poll_fixture}")
    poll_flags = []
    for marker, body in match.groupdict().items():
        header = DATABASE / f"{marker}.h"
        header.write_text(body)
        poll_flags.append(f'-D{POLL_MARKERS[marker]}="{header}"')
    commands.append(entry(poll_fixture, flags + poll_flags, compiler))
    commands.append(entry(poll_unit, flags, compiler))
    units.append(str(poll_unit))
    contexts[str(poll_fixture)] = [str(poll_unit)]
    (DATABASE / "compile_commands.json").write_text(
        json.dumps(commands, indent=2) + "\n"
    )
    (DATABASE / "units.json").write_text(
        json.dumps(
            {
                "target": target,
                "units": units,
                "contexts": contexts,
            },
            indent=2,
        )
        + "\n"
    )
    print(f"C compilation database: {len(commands)} entries in {DATABASE}", flush=True)
    return units, contexts, commands


def remap_diagnostics(output, unit):
    """clang-tidy reports physical lines; honor the generated #line mappings."""
    locations = {}
    file, line = str(unit), 1
    for physical, text in enumerate(Path(unit).read_text().splitlines(), 1):
        directive = re.fullmatch(r'#line (\d+) "([^"]+)"', text)
        if directive:
            line, file = int(directive[1]), directive[2]
        else:
            locations[physical] = (file, line)
            line += 1

    def replace(match):
        file, line = locations.get(int(match[1]), (str(unit), int(match[1])))
        return f"{file}:{line}:"

    return re.sub(re.escape(str(unit)) + r":(\d+):", replace, output)


def lint_units(selected, units, contexts, commands):
    chosen = {
        context for file in selected for context in contexts.get(str(file), [str(file)])
    }
    headers = {file.resolve() for file in selected if file.suffix == ".h"}
    if headers:
        # Use the same include paths and defines as Clang's real translation
        # units. A scoped header check also analyzes its transitive consumers.
        candidates = set(units) - chosen
        for entry in commands:
            unit = entry["file"]
            if unit not in candidates:
                continue
            arguments = entry["arguments"]
            dependencies = subprocess.run(
                [*arguments[:-2], "-MM", "-MG", "-MT", "rinzu-dependencies", unit],
                cwd=entry["directory"],
                capture_output=True,
                text=True,
            )
            _, separator, inputs = dependencies.stdout.partition(":")
            if dependencies.returncode or not separator:
                chosen.add(unit)
                continue
            files = shlex.split(inputs.replace("\\\n", "").replace("$$", "$"))
            if any(
                (Path(entry["directory"]) / file).resolve() in headers for file in files
            ):
                chosen.add(unit)
    return sorted(chosen)


def lint_files(paths, driver=None):
    tidy = tool("clang-tidy")
    config = f"--config-file={ROOT / '.clang-tidy'}"
    units, contexts, commands = compilation_database(driver)
    if paths:
        target = json.loads((DATABASE / "toolchain.json").read_text())["target"]
        selected = selected_files(paths, compilation_files(target))
        units = lint_units(selected, units, contexts, commands)
    for unit in units:
        print(f"C lint: {os.path.relpath(unit, ROOT)}", flush=True)
        # Analyze header paths with the definitions and callers in their real
        # consumers. Standalone headers get compiler and AST-based tidy checks.
        checks = ["--checks=-clang-analyzer-*"] if Path(unit).suffix == ".h" else []
        result = subprocess.run(
            [tidy, "--quiet", config, *checks, "-p", str(DATABASE), unit],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        print(remap_diagnostics(result.stdout, unit), end="", flush=True)
        print(
            remap_diagnostics(result.stderr, unit), end="", file=sys.stderr, flush=True
        )
        result.check_returncode()
    print(f"C lint passed: {len(units)} translation units", flush=True)


def main():
    # Forward LSP flags verbatim; argparse must not consume clangd's options.
    if len(sys.argv) > 1 and sys.argv[1] == "clangd":
        executable = tool("clangd")
        os.execv(executable, [executable, *sys.argv[2:]])
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "command", choices=["fmt", "fmt-write", "lint", "db", "versions"]
    )
    parser.add_argument(
        "--rinzu", type=Path, help="use a prebuilt CLI for lint/db source generation"
    )
    parser.add_argument("paths", nargs="*")
    arguments = parser.parse_args()
    if arguments.command.startswith("fmt"):
        format_files(arguments.paths, arguments.command == "fmt-write")
    elif arguments.command == "lint":
        lint_files(arguments.paths, arguments.rinzu)
    elif arguments.command == "db":
        compilation_database(arguments.rinzu)
    else:
        for name in ["clang-format", "clang-tidy", "clangd"]:
            run([tool(name), "--version"])


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        print(
            f"native quality: {Path(error.cmd[0]).name} exited with status {error.returncode}",
            file=sys.stderr,
        )
        sys.exit(1)
    except (RuntimeError, OSError) as error:
        print(f"native quality: {error}", file=sys.stderr)
        sys.exit(1)
