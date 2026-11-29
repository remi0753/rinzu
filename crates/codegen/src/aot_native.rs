//! Checked inputs to the private native runtime tables.
use rinzu_runtime::data::NativeRecordLayout;

#[derive(Default)]
pub struct NativeAot {
    pub calls: Vec<Call>,
    pub targets: Vec<CallbackTarget>,
    pub records: Vec<NativeRecordLayout>,
    pub deployment: Deployment,
    pub imports: Vec<(u64, String)>,
    pub file_read_keys: Vec<u64>,
}

pub struct Call {
    pub parameters: Vec<Parameter>,
    pub result: ResultSlot,
    pub symbol: String,
    pub consume_returns: bool,
    pub supplant: Option<String>,
}

pub struct ResultSlot {
    pub kind: u32,
    pub ty: usize,
    pub length: u64,
}

pub struct Parameter {
    pub kind: u32,
    pub scalar: u32,
    pub length: u64,
    pub targets: Vec<u64>,
    pub callback: Option<Callback>,
}

pub struct Callback {
    pub parameters: Vec<Parameter>,
    pub result: ResultSlot,
    pub userdata: bool,
    pub foreign_eligible: bool,
    pub capture: Option<usize>,
}

pub enum CallbackTarget {
    Unavailable,
    BytesLength(u64),
    StringLength,
    Managed {
        name: String,
        fallback: Option<Fallback>,
    },
    Native,
}

pub enum Fallback {
    Scalar(u64),
    Buffer {
        bytes: Vec<u8>,
        length: u64,
        string: bool,
    },
}

#[derive(Default)]
pub struct Deployment {
    /// A sidecar directory name, or the enclosing macOS Contents directory.
    pub sidecar: Option<String>,
    pub files: Vec<File>,
    pub libraries: Vec<Library>,
    pub calls: Vec<Binding>,
    pub targets: Vec<Option<Binding>>,
}

pub struct File {
    pub path: String,
    pub digest: [u8; 32],
}

pub struct Library {
    pub file: File,
    pub wire: Vec<u8>,
    pub imports: Vec<Import>,
    pub identity: Option<String>,
    pub provider: Option<Provider>,
}

pub struct Import {
    pub key: [u8; 32],
    pub symbol: String,
}

pub struct Provider {
    pub digest: String,
    pub images: Vec<Image>,
    pub slots: Vec<Slot>,
}

pub struct Image {
    pub path: String,
    pub bundled: bool,
    pub identity: String,
    pub digest: Option<[u8; 32]>,
}

pub struct Slot {
    pub image: usize,
    pub symbol: String,
    pub resolver: Option<String>,
    pub owner: Image,
}

#[derive(Clone, Copy)]
pub struct Binding {
    pub library: usize,
    pub import: usize,
}
