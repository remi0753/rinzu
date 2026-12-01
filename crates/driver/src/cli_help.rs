type Row = (&'static str, &'static str);

struct Command {
    name: &'static str,
    description: &'static str,
    usage: &'static [&'static str],
    arguments: &'static [Row],
    options: &'static [&'static [Row]],
    examples: &'static [Row],
}

const HELP: Row = ("-h, --help", "Show help");
const SOURCE_PATH: Row = (
    "<path>",
    "A .rinzu file or package directory (default is the current directory)",
);
const PACKAGE_PATH: Row = (
    "<package>",
    "Package directory (default is the current directory)",
);
const SDK_PATH: Row = (
    "<sdk>",
    "Source SDK directory (default is the current directory)",
);
const PROGRAM_ARGUMENTS: Row = (
    "[-- <arg>...]",
    "Pass arguments after -- to the application",
);

const INPUT_OPTIONS: &[Row] = &[
    (
        "--language 0.5",
        "Select language 0.5 explicitly for single-file input",
    ),
    (
        "--target <target>",
        "Select the host target reported by rinzu doctor",
    ),
];
const NATIVE_OPTIONS: &[Row] = &[
    ("-L <directory>", "Add a native library search directory"),
    ("-l <name>", "Link a native library by name"),
    (
        "--native-object <file>",
        "Link a native object, archive, or shared library (repeatable)",
    ),
    (
        "--native-wasm <file>",
        "Supply a native WebAssembly module (repeatable)",
    ),
    (
        "--native-header <file>",
        "Supply a C header for native ABI validation",
    ),
];
const RESOURCE_OPTIONS: &[Row] = &[
    (
        "--resource-report <file>",
        "Write a runtime resource report",
    ),
    (
        "--resource-interval-ms <ms>",
        "Set the sampling interval (default 100, 0 records start/end only).\nRequires --resource-report.",
    ),
];

const COMMAND_GROUPS: &[(&str, &[Command])] = &[
    (
        "Build and run",
        &[
            Command {
                name: "check",
                description: "Check Rinzu source and native dependencies",
                usage: &["[<path>] [options]"],
                arguments: &[SOURCE_PATH],
                options: &[INPUT_OPTIONS, NATIVE_OPTIONS],
                examples: &[
                    ("Check the current package", ""),
                    ("Check a standalone source file", "src/main.rinzu"),
                ],
            },
            Command {
                name: "run",
                description: "Run a Rinzu application with JIT compilation",
                usage: &["[<path>] [options] [-- <arg>...]"],
                arguments: &[SOURCE_PATH, PROGRAM_ARGUMENTS],
                options: &[
                    &[
                        (
                            "--progress <mode>",
                            "Show JIT progress (auto, always, or never).\nAuto is the default and requires terminals outside CI.",
                        ),
                        ("--trace", "Print an execution trace"),
                        (
                            "--diagnostic-report <file>",
                            "Write a report for rinzu diagnose",
                        ),
                    ],
                    RESOURCE_OPTIONS,
                    INPUT_OPTIONS,
                    NATIVE_OPTIONS,
                ],
                examples: &[
                    ("Run the current package", ""),
                    (
                        "Run a source file with an application argument",
                        "src/main.rinzu -- 'input data.json'",
                    ),
                    (
                        "Show JIT progress when redirecting output",
                        "./app --progress=always > output.txt",
                    ),
                ],
            },
            Command {
                name: "build",
                description: "Build an executable or export a source SDK\n\nOrdinary builds default to an output under build/.",
                usage: &[
                    "[<path>] [options]",
                    "[<sdk>] --public --output <archive.tar.gz> [options]",
                ],
                arguments: &[SOURCE_PATH, SDK_PATH],
                options: &[
                    &[
                        (
                            "--output <path>",
                            "Set the executable, SDK directory, or archive output path",
                        ),
                        (
                            "--public",
                            "Export a source SDK archive (requires --output)",
                        ),
                    ],
                    INPUT_OPTIONS,
                    NATIVE_OPTIONS,
                ],
                examples: &[
                    ("Build an application executable", "./app --output ./my-app"),
                    (
                        "Export a source SDK archive",
                        "./sdk --public --output ./my-sdk.tar.gz",
                    ),
                ],
            },
            Command {
                name: "verify-aot",
                description: "Compare JIT and AOT results, output, and shutdown behavior\n\nChoose at most one cancellation, allocation, or shutdown option.",
                usage: &["[<path>] [options] [-- <arg>...]"],
                arguments: &[SOURCE_PATH, PROGRAM_ARGUMENTS],
                options: &[
                    &[
                        (
                            "--cancel-after-polls <n>",
                            "Request cancellation after n polls",
                        ),
                        (
                            "--cancel-worker-after-polls <n>",
                            "Request worker cancellation after n polls",
                        ),
                        (
                            "--max-allocations <n>",
                            "Set the allocation limit to test overload behavior",
                        ),
                        (
                            "--shutdown-after-polls <n>",
                            "Request shutdown after n polls",
                        ),
                    ],
                    INPUT_OPTIONS,
                    NATIVE_OPTIONS,
                ],
                examples: &[(
                    "Compare both execution modes with the same arguments",
                    "./app -- input.json",
                )],
            },
        ],
    ),
    (
        "Development and diagnostics",
        &[
            Command {
                name: "fmt",
                description: "Format Rinzu source files\n\nPass one file or - by itself to print formatted source to stdout.\nDirectory scans skip hidden, build, and target directories and symlinks.",
                usage: &["<file>", "(--check | --write) <path>...", "[--check] -"],
                arguments: &[
                    ("<file>", "A single .rinzu source file"),
                    ("<path>", "A .rinzu file or a directory to scan recursively"),
                    ("-", "Read source from stdin"),
                ],
                options: &[&[
                    (
                        "--check",
                        "Exit with status 1 if formatting changes are needed",
                    ),
                    ("--write", "Apply formatting to the selected files"),
                    (
                        "--",
                        "Treat following arguments as paths, including names starting with -",
                    ),
                ]],
                examples: &[
                    ("Check a source directory", "--check src/"),
                    ("Format a file in place", "--write src/main.rinzu"),
                    ("Format source from stdin", "- < src/main.rinzu"),
                ],
            },
            Command {
                name: "test",
                description: "Run package main, test files, or documentation examples\n\nUse resource options for package main. Use test selection and reporting\noptions for test files and documentation examples.",
                usage: &[
                    "[<package>] [options]",
                    "<test-path> [options]",
                    "[<package>] --doc <file> [options]",
                ],
                arguments: &[
                    PACKAGE_PATH,
                    (
                        "<test-path>",
                        "The package's tests/ directory, a subdirectory, or a .test.rinzu file there",
                    ),
                ],
                options: &[
                    &[
                        (
                            "--doc <file>",
                            "Run explicit rinzu-test blocks from a Markdown file (repeatable)",
                        ),
                        ("--list", "List selected test entries"),
                        (
                            "--filter <text>",
                            "Select entries whose identifiers contain the given text",
                        ),
                        (
                            "--case <name>",
                            "Run one named case in a single .test.rinzu file.\nUse without --doc or --list.",
                        ),
                        (
                            "--format <text|json>",
                            "Set the report format (default text)",
                        ),
                        (
                            "--timeout-ms <ms>",
                            "Limit each worker run (1–600000 ms, default 60000)",
                        ),
                    ],
                    RESOURCE_OPTIONS,
                    NATIVE_OPTIONS,
                ],
                examples: &[
                    ("Run main from the current package", "."),
                    ("List test files selected under tests/", "./tests --list"),
                    (
                        "Run a named case from one test file",
                        "./tests/math.test.rinzu --case addition",
                    ),
                    ("Run documentation examples", ". --doc README.md"),
                ],
            },
            Command {
                name: "dev",
                description: "Watch a package and restart its application after edits\n\nUse --restart cooperative to request shutdown and wait for cleanup before\nrestarting. The timeout, force, and stdin options apply to this mode.",
                usage: &["[<package>] [options] [-- <arg>...]"],
                arguments: &[
                    PACKAGE_PATH,
                    (
                        "[-- <arg>...]",
                        "Pass arguments after -- to the application on every restart",
                    ),
                ],
                options: &[&[
                    ("--once", "Run once and exit (use without restart options)"),
                    (
                        "--poll-ms <ms>",
                        "Set the file polling interval (default 200)",
                    ),
                    (
                        "--restart <mode>",
                        "Choose immediate (default) or cooperative restart",
                    ),
                    (
                        "--shutdown-timeout-ms <ms>",
                        "Set the cooperative shutdown timeout (default 5000)",
                    ),
                    (
                        "--on-timeout force",
                        "Allow forced termination when cooperative shutdown times out",
                    ),
                    (
                        "--stdin null",
                        "Run the cooperative child with stdin connected to /dev/null",
                    ),
                ]],
                examples: &[
                    (
                        "Watch the application and pass it an argument",
                        "./app -- input.json",
                    ),
                    (
                        "Wait for cleanup on each restart",
                        "./app --restart cooperative",
                    ),
                ],
            },
            Command {
                name: "diagnose",
                description: "Analyze a report produced by rinzu run --diagnostic-report",
                usage: &["<report.json> [options]"],
                arguments: &[("<report.json>", "Diagnostic report to analyze")],
                options: &[&[
                    ("--resources <file>", "Include a runtime resource report"),
                    ("--native-log <file>", "Include a native diagnostics log"),
                    ("--trace <file>", "Include an execution trace"),
                    (
                        "--exit-record <file>",
                        "Include a separately captured exit record",
                    ),
                    (
                        "--format <text|json>",
                        "Set the output format (default text)",
                    ),
                ]],
                examples: &[(
                    "Write an investigation as JSON",
                    "report.json --format json",
                )],
            },
            Command {
                name: "editor",
                description: "Start the versioned editor protocol",
                usage: &["--stdio [<workspace>]"],
                arguments: &[("<workspace>", "Directory to use as the editor workspace")],
                options: &[&[(
                    "--stdio",
                    "Exchange JSON Lines messages over stdin and stdout (required)",
                )]],
                examples: &[("Start the protocol for the current directory", "--stdio .")],
            },
        ],
    ),
    (
        "Packages and distribution",
        &[
            Command {
                name: "modules",
                description: "Manage a project's source SDK dependencies and modules lock",
                usage: &["<subcommand> [arguments]"],
                arguments: &[],
                options: &[],
                examples: &[],
            },
            Command {
                name: "lock",
                description: "Generate or check a package lock",
                usage: &["[<package>] [options]"],
                arguments: &[PACKAGE_PATH],
                options: &[
                    &[("--check", "Verify the existing lock without writing it")],
                    NATIVE_OPTIONS,
                ],
                examples: &[
                    ("Generate the application's package lock", "./app"),
                    ("Check the current package's lock", "--check"),
                ],
            },
            Command {
                name: "api",
                description: "Export or compare the public API of a source SDK",
                usage: &["[<sdk>] [options]"],
                arguments: &[SDK_PATH],
                options: &[
                    &[
                        (
                            "--output <file>",
                            "Write the JSON API snapshot (default build/package-api-v4.json)",
                        ),
                        (
                            "--compare <file>",
                            "Compare with a previous API snapshot and write a report",
                        ),
                        ("--markdown <file>", "Write a Markdown API reference"),
                    ],
                    NATIVE_OPTIONS,
                ],
                examples: &[(
                    "Generate a JSON snapshot and Markdown reference",
                    "./sdk --output api.json --markdown api.md",
                )],
            },
            Command {
                name: "bundle",
                description: "Build and ad-hoc sign a macOS application bundle",
                usage: &["[<package>] [options]"],
                arguments: &[PACKAGE_PATH],
                options: &[
                    &[
                        (
                            "--config <file>",
                            "Set the package-relative config path (default macos-app.json)",
                        ),
                        (
                            "--output <path.app>",
                            "Write a new .app (default build/<app-name>.app)",
                        ),
                    ],
                    NATIVE_OPTIONS,
                ],
                examples: &[(
                    "Build a bundle from an application package",
                    "./app --output ./MyApp.app",
                )],
            },
            Command {
                name: "bundle-verify",
                description: "Verify a macOS bundle's files and code signature",
                usage: &["<path.app>"],
                arguments: &[("<path.app>", "Application bundle created by rinzu bundle")],
                options: &[],
                examples: &[("Verify a generated bundle", "./MyApp.app")],
            },
            Command {
                name: "toolchain-bundle",
                description: "Export a relocatable Rinzu toolchain",
                usage: &["--output <directory> [--precompile-sdk <name>]..."],
                arguments: &[],
                options: &[&[
                    (
                        "--output <directory>",
                        "Write the toolchain into a new directory (required)",
                    ),
                    (
                        "--precompile-sdk <name>",
                        "Precompile a standard or official SDK (repeatable)",
                    ),
                ]],
                examples: &[(
                    "Export a toolchain with a precompiled SQLite SDK",
                    "--output ./toolchain --precompile-sdk rinzu.sqlite",
                )],
            },
        ],
    ),
    (
        "Toolchain checks and fixtures",
        &[
            Command {
                name: "doctor",
                description: "Report the host target, toolchain status, and SDK requirements",
                usage: &["[--sdk <name>]"],
                arguments: &[],
                options: &[&[(
                    "--sdk <name>",
                    "Also check the requirements for an official SDK",
                )]],
                examples: &[
                    ("Inspect the installed toolchain", ""),
                    ("Check the SDL2 SDK", "--sdk rinzu.sdl2"),
                ],
            },
            Command {
                name: "verify-appkit",
                description: "Compare JIT and AOT for the AppKit compatibility sample",
                usage: &["[<package>] [--output <path.app>]"],
                arguments: &[PACKAGE_PATH],
                options: &[&[(
                    "--output <path.app>",
                    "Write the sample bundle (default build/v0_2_appkit.app)",
                )]],
                examples: &[(
                    "Verify and bundle the AppKit sample package",
                    "./appkit --output ./AppKitSample.app",
                )],
            },
            Command {
                name: "verify-async",
                description: "Exercise the source async runtime and report its outcome",
                usage: &["[<package>]"],
                arguments: &[PACKAGE_PATH],
                options: &[],
                examples: &[("Run the source async verifier in the current package", ".")],
            },
            Command {
                name: "release",
                description: "Build and verify artifacts for the historical v0.1 release sample",
                usage: &["[<package>] [--output <directory>]"],
                arguments: &[PACKAGE_PATH],
                options: &[&[(
                    "--output <directory>",
                    "Set the artifact directory (default build/release-v0.1)",
                )]],
                examples: &[(
                    "Build release artifacts from the sample package",
                    "./sample --output ./release-artifacts",
                )],
            },
            Command {
                name: "run-empty",
                description: "Smoke-test standalone runtime startup and shutdown",
                usage: &[""],
                arguments: &[],
                options: &[],
                examples: &[],
            },
            Command {
                name: "native-quality-sources",
                description: "Generate C source fragments for the native quality tools",
                usage: &["<directory>"],
                arguments: &[("<directory>", "Output directory for generated sources")],
                options: &[],
                examples: &[(
                    "Generate runtime source fragments under build/",
                    "build/native-quality",
                )],
            },
        ],
    ),
];

const MODULE_COMMANDS: &[Command] = &[
    Command {
        name: "add",
        description: "Add a source SDK to rinzu.toml and pin its dependency graph",
        usage: &["<sdk-name> <source>"],
        arguments: &[
            ("<sdk-name>", "The SDK's package name"),
            ("<source>", "An HTTPS URL or a local SDK archive path"),
        ],
        options: &[],
        examples: &[(
            "Add an SDK from a local archive",
            "metrics ./metrics.tar.gz",
        )],
    },
    Command {
        name: "sync",
        description: "Restore the SDKs pinned in the project's modules lock",
        usage: &["[--offline]"],
        arguments: &[],
        options: &[&[(
            "--offline",
            "Restore from local archives and the cache without downloading",
        )]],
        examples: &[
            ("Restore pinned dependencies in the current project", ""),
            ("Restore without network access", "--offline"),
        ],
    },
    Command {
        name: "relock",
        description: "Refresh declaration fingerprints using the installed, pinned sources",
        usage: &[""],
        arguments: &[],
        options: &[],
        examples: &[],
    },
];

pub fn print_root() {
    println!(
        "Rinzu toolchain\n\nUsage:\n  rinzu <command> [arguments]\n  rinzu [--help | --version]"
    );
    for (group, commands) in COMMAND_GROUPS {
        print_commands(group, commands);
    }
    print_rows(
        "Options",
        [HELP, ("-V, --version", "Show the Rinzu version")].into_iter(),
    );
    println!("\nUse \"rinzu <command> --help\" or \"rinzu help <command>\" for command details.");
}

pub fn show(name: &str, arguments: &[String]) -> Result<bool, String> {
    match name {
        "--help" | "-h" => print_root(),
        "help" => print_path(arguments.iter().map(String::as_str))?,
        "modules" => return show_modules(arguments),
        _ => {
            if !help_requested(name, arguments) {
                return Ok(false);
            }
            let Some(command) = find_command(name) else {
                return Ok(false);
            };
            command.print(name);
        }
    }
    Ok(true)
}

fn show_modules(arguments: &[String]) -> Result<bool, String> {
    let path = match arguments {
        [] => &[][..],
        [first, rest @ ..] if first == "help" => rest,
        [first, ..] if is_help_flag(first) => &[],
        [verb, flag, ..] if is_help_flag(flag) => std::slice::from_ref(verb),
        [verb, rest @ ..] if verb == "sync" && help_requested(verb, rest) => {
            std::slice::from_ref(verb)
        }
        _ => return Ok(false),
    };
    print_path(std::iter::once("modules").chain(path.iter().map(String::as_str)))?;
    Ok(true)
}

fn is_help_flag(argument: &str) -> bool {
    matches!(argument, "-h" | "--help")
}

fn help_requested(name: &str, arguments: &[String]) -> bool {
    let mut arguments = arguments.iter().map(String::as_str);
    while let Some(argument) = arguments.next() {
        match (name, argument) {
            (_, "--") => break,
            (_, "-h" | "--help") => return true,
            // These commands accept dash-prefixed paths in these positions.
            ("editor", "--stdio")
            | ("release" | "verify-appkit" | "toolchain-bundle", "--output") => {
                arguments.next();
            }
            _ => {}
        }
    }
    false
}

fn print_path<'a>(mut path: impl Iterator<Item = &'a str>) -> Result<(), String> {
    match (path.next(), path.next(), path.next()) {
        (None | Some("-h" | "--help"), None, None) => print_root(),
        (Some(name), None, None) => find_command(name)
            .ok_or_else(|| format!("unknown command `{name}`. See `rinzu --help`."))?
            .print(name),
        (Some("modules"), Some(name), None) => MODULE_COMMANDS
            .iter()
            .find(|command| command.name == name)
            .ok_or_else(|| {
                format!("unknown modules command `{name}`. See `rinzu modules --help`.")
            })?
            .print(&format!("modules {name}")),
        _ => return Err("usage: rinzu help [<command> [<subcommand>]]".into()),
    }
    Ok(())
}

fn find_command(name: &str) -> Option<&'static Command> {
    COMMAND_GROUPS
        .iter()
        .flat_map(|(_, commands)| *commands)
        .find(|command| command.name == name)
}

impl Command {
    fn print(&self, name: &str) {
        let invocation = format!("rinzu {name}");
        println!("{}\n\nUsage:", self.description);
        for usage in self.usage {
            print_invocation(&invocation, usage);
        }
        if name == "modules" {
            print_commands("Commands", MODULE_COMMANDS);
        }
        print_rows("Arguments", self.arguments.iter().copied());
        print_rows(
            "Options",
            self.options
                .iter()
                .flat_map(|options| options.iter().copied())
                .chain(std::iter::once(HELP)),
        );
        if name == "modules" {
            println!("\nUse \"rinzu modules <subcommand> --help\" for subcommand details.");
        }
        if !self.examples.is_empty() {
            println!("\nExamples:");
            for (index, (description, arguments)) in self.examples.iter().enumerate() {
                if index > 0 {
                    println!();
                }
                println!("  # {description}");
                print_invocation(&invocation, arguments);
            }
        }
    }
}

fn print_invocation(invocation: &str, arguments: &str) {
    if arguments.is_empty() {
        println!("  {invocation}");
    } else {
        println!("  {invocation} {arguments}");
    }
}

fn print_commands(title: &str, commands: &[Command]) {
    print_rows(
        title,
        commands.iter().map(|command| {
            (
                command.name,
                command.description.lines().next().unwrap_or_default(),
            )
        }),
    );
}

fn print_rows(title: &str, rows: impl Iterator<Item = Row> + Clone) {
    let Some(width) = rows.clone().map(|(label, _)| label.len()).max() else {
        return;
    };
    println!("\n{title}:");
    for (label, description) in rows {
        if let Some((first, rest)) = description.split_once('\n') {
            println!("  {label:width$}  {first}");
            for line in rest.lines() {
                println!("  {:width$}  {line}", "");
            }
        } else {
            println!("  {label:width$}  {description}");
        }
    }
}
