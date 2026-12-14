//! Persist a successful checked program's relocatable Cranelift definitions.
use super::*;
use crate::source_package_cache;
use rinzu_bindgen::source_package::sha256;
use rinzu_codegen::{AsyncJitCode, AsyncJitCompiler, AsyncJitFunctionCache, AsyncJitImage};
use rinzu_compiler::timing;
use std::collections::BTreeSet;
use std::fs::{Metadata, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

mod functions;

const IMAGE: &str = "code.bin";
const METADATA: &str = "metadata.msgpack";

struct Cache {
    directory: PathBuf,
    key: String,
    uid: u32,
}

pub(super) struct Pending {
    image: Option<Write>,
    functions: Option<Write>,
}

struct Write {
    cache: Cache,
    files: BTreeMap<String, Vec<u8>>,
}

pub(super) fn prepare(
    manifest: &Manifest,
    artifact: &FrontendArtifact,
    aot: &BaselineAotObject,
    symbols: &[String],
    generation: Option<&str>,
) -> Result<(PreparedAsyncJit, Option<Pending>), String> {
    let compiler = AsyncJitCompiler::new().map_err(|error| format!("{error:#}"))?;
    let cache =
        generation.and_then(|generation| Cache::image(&manifest.root, &compiler, generation));
    if let Some(cache) = &cache {
        let result = cache.restore(&compiler, aot, symbols);
        let _timing = timing::span(if result.is_some() {
            "jit.managed.cache.hit"
        } else {
            "jit.managed.cache.miss"
        });
        if let Some(prepared) = result {
            return Ok((prepared, None));
        }
    }
    let function_cache = cache
        .as_ref()
        .and_then(|_| Cache::functions(&manifest.root, &compiler));
    let mut functions = function_cache.as_ref().map(functions::Functions::load);
    let (prepared, image) = compiler
        .prepare_with_cache(
            &artifact.ir,
            cache.is_some(),
            functions
                .as_mut()
                .map(|cache| cache as &mut dyn AsyncJitFunctionCache),
        )
        .map_err(|error| format!("{error:#}"))?;
    let image = cache
        .zip(image)
        .and_then(|(cache, image)| cache.capture(image));
    let functions = function_cache
        .zip(functions)
        .and_then(|(cache, functions)| functions.capture(cache));
    let pending = (image.is_some() || functions.is_some()).then_some(Pending { image, functions });
    Ok((prepared, pending))
}

fn function_key(compiler: &AsyncJitCompiler) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&(
        crate::source_native_package::compiler_digest()?,
        rinzu_codegen::BASELINE_RUNTIME_ABI_REVISION,
        compiler.cache_identity(),
    ))
    .map_err(|error| error.to_string())
}

// Only __script-host prepare compiles the trusted template. Capture relocatable
// function bodies, never its application descriptor, globals or entry point.
const SCRIPT_PACK: &str = "jit-functions.bin";
const DIGEST: usize = 64; // SHA-256 in hex

pub(super) fn precompile(directory: &Path, artifact: &FrontendArtifact) -> Result<(), String> {
    let compiler = AsyncJitCompiler::new().map_err(|e| format!("{e:#}"))?;
    let mut functions = functions::Functions::default();
    compiler
        .prepare_with_cache(&artifact.ir, false, Some(&mut functions))
        .map_err(|e| format!("prepare script functions: {e:#}"))?;
    let mut pack = functions.encode();
    pack.extend_from_slice(sha256(&function_key(&compiler)?).as_bytes());
    pack.extend_from_slice(sha256(&pack).as_bytes());
    checked(std::fs::write(directory.join(SCRIPT_PACK), pack))
}

fn script_functions(
    directory: &Path,
    compiler: &AsyncJitCompiler,
) -> Result<Option<functions::ReadOnly>, String> {
    let mut span = timing::span("jit.managed.precompiled");
    let path = directory.join(SCRIPT_PACK);
    // The embedding application authenticates the entire distribution.
    // Validate the pack before interpreting any of its opaque stencils.
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let invalid = "invalid prepared script functions";
    let meta = checked(file.metadata())?;
    let limit = (AsyncJitCode::MAX_BYTES + 2 * DIGEST) as u64;
    if !meta.is_file() || meta.len() > limit || meta.len() < (2 * DIGEST) as u64 {
        return Err(invalid.into());
    }
    let mut pack = Vec::with_capacity(meta.len() as usize);
    checked(file.by_ref().take(limit + 1).read_to_end(&mut pack))?;
    if pack.len() as u64 != meta.len() {
        return Err(invalid.into());
    }
    let seal = pack.len() - DIGEST;
    let key = seal - DIGEST;
    if sha256(&pack[..seal]).as_bytes() != &pack[seal..] {
        return Err(invalid.into());
    }
    // For a different CPU/ISA configuration, compile the checked IR normally.
    if sha256(&function_key(compiler)?).as_bytes() != &pack[key..seal] {
        return Ok(None);
    }
    pack.truncate(key);
    span.set_counter("bytes", pack.len() as u64);
    let functions = functions::Functions::decode(pack).ok_or(invalid)?;
    Ok(Some(functions::ReadOnly(functions)))
}

pub(super) fn prepare_script(
    directory: &Path,
    artifact: &FrontendArtifact,
) -> Result<PreparedAsyncJit, String> {
    let compiler = AsyncJitCompiler::new().map_err(|e| format!("{e:#}"))?;
    let mut seed = script_functions(directory, &compiler)?;
    compiler
        .prepare_with_cache(
            &artifact.ir,
            false,
            seed.as_mut().map(|s| s as &mut dyn AsyncJitFunctionCache),
        )
        .map(|(prepared, _)| prepared)
        .map_err(|e| format!("{e:#}"))
}

impl Cache {
    fn image(root: &Path, compiler: &AsyncJitCompiler, generation: &str) -> Option<Self> {
        let _timing = timing::span("jit.managed.cache.key");
        let wire = serde_json::to_vec(&(
            generation,
            rinzu_codegen::BASELINE_RUNTIME_ABI_REVISION,
            compiler.cache_identity(),
        ))
        .ok()?;
        Self::open(root, "jit-code-v1", &wire)
    }

    fn functions(root: &Path, compiler: &AsyncJitCompiler) -> Option<Self> {
        let _timing = timing::span("jit.managed.function-cache.key");
        let wire = function_key(compiler).ok()?;
        Self::open(root, "jit-functions-v1", &wire)
    }

    fn open(root: &Path, namespace: &str, wire: &[u8]) -> Option<Self> {
        let (directory, key) = source_package_cache::user_directory(root, namespace, wire).ok()?;
        // SAFETY: geteuid reads the process's effective user ID.
        let uid = unsafe { libc::geteuid() };
        let cache = Self {
            directory,
            key,
            uid,
        };
        cache.owned_directories().then_some(cache)
    }

    fn owned_directories(&self) -> bool {
        // Check the entry, its namespace and the configured user cache root.
        self.directory.ancestors().take(3).all(|path| {
            path.symlink_metadata()
                .is_ok_and(|metadata| metadata.is_dir() && owned(&metadata, self.uid))
        })
    }

    fn restore(
        &self,
        compiler: &AsyncJitCompiler,
        aot: &BaselineAotObject,
        symbols: &[String],
    ) -> Option<PreparedAsyncJit> {
        let mut timing = timing::span("jit.managed.cache.lookup");
        let files = self.completed(&[IMAGE, METADATA])?;
        timing.set_counter(
            "bytes",
            files.values().map(|bytes| bytes.len() as u64).sum(),
        );
        drop(timing);
        let timing = timing::span("jit.managed.cache.decode");
        let image = rmp_serde::from_slice(&files[METADATA]).ok()?;
        drop(timing);
        compiler.restore(aot, symbols, image, &files[IMAGE]).ok()
    }

    fn completed(&self, names: &[&str]) -> Option<BTreeMap<String, Vec<u8>>> {
        let names = names
            .iter()
            .map(|name| (*name).into())
            .collect::<BTreeSet<_>>();
        source_package_cache::completed_with_reader(
            &self.directory,
            &self.key,
            &[],
            |_| Some((names, ())),
            |path| self.read(path),
        )
        .map(|(files, ())| files)
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        let limit = if path.file_name()?.to_str()? == "receipt.json" {
            4096
        } else {
            AsyncJitCode::MAX_BYTES as u64
        };
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || !owned(&metadata, self.uid) || metadata.len() > limit {
            return None;
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(limit + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= limit).then_some(bytes)
    }

    fn capture(self, image: AsyncJitImage) -> Option<Write> {
        let _timing = timing::span("jit.managed.cache.encode");
        let metadata = rmp_serde::to_vec(&image.metadata).ok()?;
        (metadata.len() <= AsyncJitCode::MAX_BYTES).then_some(Write {
            cache: self,
            files: BTreeMap::from([(IMAGE.into(), image.bytes), (METADATA.into(), metadata)]),
        })
    }
}

impl Pending {
    pub(super) fn store(self) {
        if let Some(image) = self.image {
            image.store("jit.managed.cache.store");
        }
        if let Some(functions) = self.functions {
            functions.store("jit.managed.function-cache.store");
        }
    }
}

impl Write {
    fn store(self, phase: &'static str) {
        let mut timing = timing::span(phase);
        if self.cache.owned_directories() {
            timing.set_counter(
                "bytes",
                self.files.values().map(|bytes| bytes.len() as u64).sum(),
            );
            let stored = source_package_cache::store(
                &self.cache.directory,
                &self.cache.key,
                &self.files,
                None,
            );
            timing.set_counter("stored", u64::from(stored.is_ok()));
        }
    }
}

fn owned(metadata: &Metadata, uid: u32) -> bool {
    metadata.uid() == uid && metadata.mode() & 0o022 == 0
}
