use std::env;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail, ensure};
use rinzu_conformance::stress::{StressConfig, run_host_stress};
use rinzu_trace::TraceDocument;
use serde_json::json;

fn main() -> ExitCode {
    match run(env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rinzu-conformance: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(mut arguments: impl Iterator<Item = String>) -> Result<()> {
    match arguments.next().as_deref() {
        Some("trace") if arguments.next().as_deref() == Some("validate") => {
            let path = arguments
                .next()
                .map(PathBuf::from)
                .ok_or_else(|| anyhow!("trace validate requires a file"))?;
            validate_trace(&path)
        }
        Some("trace-schema") => validate_schema_document(),
        Some("host-stress") => host_stress(arguments),
        _ => bail!(
            "usage: rinzu-conformance trace validate <file> | trace-schema | host-stress [--seed n] [--rounds n]"
        ),
    }
}

fn host_stress(mut arguments: impl Iterator<Item = String>) -> Result<()> {
    let mut config = StressConfig::default();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--seed" => {
                config.seed = arguments
                    .next()
                    .ok_or_else(|| anyhow!("--seed requires a u64"))?
                    .parse()
                    .context("parse Host stress seed")?;
            }
            "--rounds" => {
                config.rounds = arguments
                    .next()
                    .ok_or_else(|| anyhow!("--rounds requires a count"))?
                    .parse()
                    .context("parse Host stress rounds")?;
            }
            other => bail!("unknown host-stress argument `{other}`"),
        }
    }
    run_host_stress(config)?;
    println!(
        "Host stress passed: seed={}, rounds={}, producers={}, items={}",
        config.seed, config.rounds, config.producers, config.items_per_producer
    );
    Ok(())
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn validate_trace(path: &Path) -> Result<()> {
    let trace = TraceDocument::from_reader(
        File::open(path).with_context(|| format!("open {}", path.display()))?,
    )?;
    println!(
        "trace valid: {} event(s), {} semantic event(s)",
        trace.events.len(),
        trace.semantic().events.len()
    );
    Ok(())
}

fn validate_schema_document() -> Result<()> {
    let path = workspace_root().join("docs/abi/event-trace.schema.json");
    let schema: serde_json::Value = serde_json::from_reader(
        File::open(&path).with_context(|| format!("open {}", path.display()))?,
    )
    .context("parse trace JSON Schema")?;
    ensure!(
        schema.pointer("/properties/schema/const") == Some(&json!("rinzu.event-trace")),
        "trace JSON Schema has the wrong schema discriminator"
    );
    ensure!(
        schema.pointer("/properties/version/const") == Some(&json!(1)),
        "trace JSON Schema has the wrong version"
    );
    ensure!(
        schema.pointer("/$defs/event").is_some(),
        "trace JSON Schema does not define events"
    );
    println!("trace schema valid: {}", path.display());
    Ok(())
}
