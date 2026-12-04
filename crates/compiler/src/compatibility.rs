//! Language and release requirements for a resolved source graph.
use crate::package::package_diagnostic;
use crate::{Diagnostic, Manifest, ResolvedGraph};

pub const LANGUAGE: &str = "0.5";
pub const RELEASE: &str = env!("CARGO_PKG_VERSION");

pub(crate) fn version_parts<const N: usize>(value: &str) -> Option<[u32; N]> {
    let mut components = value.split('.');
    let mut result = [0; N];
    for part in &mut result {
        let component = components.next()?;
        if !component.bytes().all(|byte| byte.is_ascii_digit())
            || component.len() > 1 && component.starts_with('0')
        {
            return None;
        }
        *part = component.parse().ok()?;
    }
    components.next().is_none().then_some(result)
}

/// Check verified manifest requirements before inspecting SDK sources.
pub fn validate_graph(graph: &ResolvedGraph) -> Result<(), Vec<Diagnostic>> {
    validate_selected_toolchain(&graph.package(ResolvedGraph::ROOT).manifest)?;
    validate_minimum_toolchain(graph)
}

pub(crate) fn validate_selected_toolchain(manifest: &Manifest) -> Result<(), Vec<Diagnostic>> {
    if let Some(required) = &manifest.toolchain_version
        && required != RELEASE
    {
        return Err(diagnostic(
            manifest,
            format!("project selects Rinzu {required}; running Rinzu {RELEASE}"),
            "invoke the selected local Rinzu toolchain",
        ));
    }
    Ok(())
}

pub(crate) fn validate_minimum_toolchain(graph: &ResolvedGraph) -> Result<(), Vec<Diagnostic>> {
    let mut minimum_release = None;
    for (id, package) in graph.packages() {
        if let Some(required) = &package.manifest.minimum_toolchain {
            let version = version_parts::<3>(required).ok_or_else(|| {
                diagnostic(
                    &package.manifest,
                    format!("invalid minimum Rinzu release `{required}`"),
                    "use a major.minor.patch release number",
                )
            })?;
            if minimum_release.is_none_or(|(previous, _)| version > previous) {
                minimum_release = Some((version, id));
            }
        }
    }
    if let Some((required, id)) = minimum_release
        && !release_at_least(required)
    {
        let dependency = &graph.package(id).manifest;
        return Err(diagnostic(
            dependency,
            format!(
                "Rinzu {} or later is required ({}); running Rinzu {RELEASE}",
                dependency.minimum_toolchain.as_deref().unwrap(),
                graph.dependency_path(id)
            ),
            "invoke a local Rinzu toolchain that meets the SDK requirements",
        ));
    }
    Ok(())
}

fn release_at_least(minimum: [u32; 3]) -> bool {
    let release = RELEASE
        .split('+')
        .next()
        .expect("Cargo release is nonempty");
    let (number, preview) = release
        .split_once('-')
        .map_or((release, false), |(number, _)| (number, true));
    let current = version_parts(number).expect("Cargo release has three components");
    current > minimum || current == minimum && !preview
}

fn diagnostic(
    manifest: &Manifest,
    message: impl Into<String>,
    suggestion: impl Into<String>,
) -> Vec<Diagnostic> {
    vec![package_diagnostic(message, suggestion).with_path(manifest.root.join("rinzu.toml"))]
}
