#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;

use std::process::Command;

fn help(arguments: &[&str]) -> String {
    let output = Command::new(frozen_cli::path())
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "{arguments:?}: {output:?}");
    assert!(output.stderr.is_empty(), "{arguments:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn root_help_lists_commands_and_points_to_command_help() {
    let root = help(&["--help"]);
    for arguments in [&[][..], &["-h"], &["help"]] {
        assert_eq!(help(arguments), root);
    }
    for text in [
        "Usage:\n  rinzu <command> [arguments]",
        "Build and run:",
        "Development and diagnostics:",
        "Packages and distribution:",
        "rinzu <command> --help",
        "rinzu help <command>",
        "--version",
    ] {
        assert!(root.contains(text), "{root}");
    }
    for text in ["--native-object", "--resource-report", "__test-worker"] {
        assert!(!root.contains(text), "{root}");
    }
}

#[test]
fn public_commands_show_their_own_usage_and_options() {
    let root = help(&[]);
    for (command, detail) in [
        ("check", "--language 0.5"),
        ("run", "[-- <arg>...]"),
        ("build", "--public --output <archive.tar.gz>"),
        ("verify-aot", "--cancel-worker-after-polls <n>"),
        ("fmt", "(--check | --write) <path>..."),
        ("test", "--doc <file>"),
        ("dev", "--restart <mode>"),
        ("diagnose", "<report.json>"),
        ("editor", "--stdio [<workspace>]"),
        ("modules", "rinzu modules <subcommand> --help"),
        ("lock", "--check"),
        ("api", "--markdown <file>"),
        ("bundle", "--config <file>"),
        ("bundle-verify", "<path.app>"),
        ("toolchain-bundle", "--output <directory>"),
        ("doctor", "--sdk <name>"),
        ("verify-appkit", "--output <path.app>"),
        ("verify-async", "[<package>]"),
        ("release", "--output <directory>"),
        ("run-empty", "Smoke-test"),
        ("native-quality-sources", "<directory>"),
    ] {
        assert!(
            root.lines()
                .any(|line| line.starts_with(&format!("  {command}  "))),
            "{root}"
        );
        let output = help(&[command, "--help"]);
        assert!(
            output.contains(&format!("Usage:\n  rinzu {command}")),
            "{output}"
        );
        assert!(output.contains(detail), "{output}");
        assert!(output.contains("Options:"), "{output}");
        assert_eq!(help(&["help", command]), output);
    }
    let run = help(&["run", "--help"]);
    assert!(run.contains("Examples:"), "{run}");
    assert!(!run.contains("--public"), "{run}");
    assert_eq!(help(&["run", "-h"]), run);
    assert_eq!(help(&["run", "missing.rinzu", "--help"]), run);
}

#[test]
fn modules_help_resolves_each_subcommand() {
    let modules = help(&["modules"]);
    assert_eq!(help(&["modules", "--help"]), modules);
    for name in ["add", "sync", "relock"] {
        assert!(
            modules
                .lines()
                .any(|line| line.starts_with(&format!("  {name}  "))),
            "{modules}"
        );
        let output = help(&["modules", name, "--help"]);
        assert!(
            output.contains(&format!("Usage:\n  rinzu modules {name}")),
            "{output}"
        );
        assert_eq!(help(&["help", "modules", name]), output);
    }
    let add = help(&["modules", "add", "-h"]);
    assert!(add.contains("<sdk-name> <source>"), "{add}");
    assert!(!add.contains("--offline"), "{add}");
    let sync = help(&["modules", "sync", "--help"]);
    assert!(sync.contains("--offline"), "{sync}");
    assert_eq!(help(&["modules", "help", "sync"]), sync);
}

#[test]
fn unknown_help_topics_fail_with_a_hint() {
    for (arguments, hint) in [
        (&["missing", "--help"][..], "rinzu --help"),
        (&["help", "missing"][..], "rinzu --help"),
        (&["help", "modules", "missing"][..], "rinzu modules --help"),
    ] {
        let output = Command::new(frozen_cli::path())
            .args(arguments)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains("`missing`") && error.contains(hint),
            "{error}"
        );
    }
}
