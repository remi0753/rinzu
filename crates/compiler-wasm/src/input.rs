use rinzu_compiler::{Diagnostic, DiagnosticCode, FileId, SourceFile, SourceRange};

pub(crate) struct Project<'a> {
    pub entry: &'a str,
    pub files: Vec<SourceFile>,
    pub native_wasm: Vec<FileFields<'a>>,
}

pub(crate) fn decode(bytes: &[u8]) -> Result<Project<'_>, Vec<Diagnostic>> {
    let (entry, files, native_wasm) = unpack(bytes).ok_or_else(|| {
        vec![Diagnostic::error(
            DiagnosticCode::InvalidModulePath,
            SourceRange::empty(FileId::MANIFEST, 0),
            "invalid playground source packet",
            "send a workspace with an entry path, UTF-8 source files, and Wasm inputs",
        )]
    })?;
    let files = files
        .into_iter()
        .enumerate()
        .map(|(index, (path, bytes))| {
            SourceFile::from_utf8(FileId(index as u32 + 1), path, bytes.to_vec()).map_err(
                |errors| {
                    errors
                        .into_iter()
                        .map(|error| error.with_path(path))
                        .collect::<Vec<_>>()
                },
            )
        })
        .collect::<Result<_, _>>()?;
    Ok(Project {
        entry,
        files,
        native_wasm,
    })
}

pub(crate) type FileFields<'a> = (&'a str, &'a [u8]);

fn unpack(bytes: &[u8]) -> Option<(&str, Vec<FileFields<'_>>, Vec<FileFields<'_>>)> {
    let (&version, mut bytes) = bytes.split_first()?;
    if version != super::wire::VERSION {
        return None;
    }
    let entry = std::str::from_utf8(field(&mut bytes)?).ok()?;
    let files = files_from_packet(&mut bytes)?;
    let native_wasm = files_from_packet(&mut bytes)?;
    bytes.is_empty().then_some((entry, files, native_wasm))
}

fn files_from_packet<'a>(bytes: &mut &'a [u8]) -> Option<Vec<FileFields<'a>>> {
    let (count, tail) = bytes.split_first_chunk::<4>()?;
    *bytes = tail;
    let mut files = Vec::new();
    for _ in 0..u32::from_le_bytes(*count) {
        let path = std::str::from_utf8(field(bytes)?).ok()?;
        files.push((path, field(bytes)?));
    }
    Some(files)
}

fn field<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, tail) = bytes.split_first_chunk::<4>()?;
    let (field, remaining) = tail.split_at_checked(u32::from_le_bytes(*length) as usize)?;
    *bytes = remaining;
    Some(field)
}
