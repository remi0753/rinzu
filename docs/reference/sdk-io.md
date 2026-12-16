# rinzu.io API reference

Generated from checked public exports and captured source comments.

Language: `rinzu-0.5` · target: `aarch64-apple-darwin` · semantics: `rinzu-language-0.5-r86`.

## rinzu.io.File

Checked type: `File`.

opaque · [source](../../sdk/io/src/io.rinzu#L13).

```rinzu
opaque File;
```

## rinzu.io.FileFailure

Checked type: `{path:String,phase:FilePhase,status:Option<Int>,temporaryName:Option<String>}`.

type-alias · [source](../../sdk/io/src/io.rinzu#L486).

```rinzu
type FileFailure = {
    path: String,
    phase: FilePhase,
    status: Option<Int>,
    temporaryName: Option<String>
};
```

## rinzu.io.FileOperationFailed

error · [source](../../sdk/io/src/io.rinzu#L493).

```rinzu
error FileOperationFailed
```

### field payload

[source](../../sdk/io/src/io.rinzu#L494).

```rinzu
payload: FileFailure
```

## rinzu.io.FilePhase

enum · [source](../../sdk/io/src/io.rinzu#L469).

```rinzu
enum FilePhase
```

### variant ValidatePath

[source](../../sdk/io/src/io.rinzu#L470).

```rinzu
ValidatePath
```

### variant Submit

[source](../../sdk/io/src/io.rinzu#L471).

```rinzu
Submit
```

### variant OpenFile

[source](../../sdk/io/src/io.rinzu#L472).

```rinzu
OpenFile
```

### variant Read

[source](../../sdk/io/src/io.rinzu#L473).

```rinzu
Read
```

### variant OpenDirectory

[source](../../sdk/io/src/io.rinzu#L474).

```rinzu
OpenDirectory
```

### variant InspectDestination

[source](../../sdk/io/src/io.rinzu#L475).

```rinzu
InspectDestination
```

### variant CreateTemporary

[source](../../sdk/io/src/io.rinzu#L476).

```rinzu
CreateTemporary
```

### variant Write

[source](../../sdk/io/src/io.rinzu#L477).

```rinzu
Write
```

### variant CopyMetadata

[source](../../sdk/io/src/io.rinzu#L478).

```rinzu
CopyMetadata
```

### variant Flush

[source](../../sdk/io/src/io.rinzu#L479).

```rinzu
Flush
```

### variant Install

[source](../../sdk/io/src/io.rinzu#L480).

```rinzu
Install
```

### variant CloseFile

[source](../../sdk/io/src/io.rinzu#L481).

```rinzu
CloseFile
```

### variant RemoveTemporary

[source](../../sdk/io/src/io.rinzu#L482).

```rinzu
RemoveTemporary
```

### variant CloseDirectory

[source](../../sdk/io/src/io.rinzu#L483).

```rinzu
CloseDirectory
```

## rinzu.io.InstallUncertain

error · [source](../../sdk/io/src/io.rinzu#L509).

```rinzu
error InstallUncertain
```

### field payload

[source](../../sdk/io/src/io.rinzu#L510).

```rinzu
payload: FileFailure
```

## rinzu.io.InvalidFileUtf8

error · [source](../../sdk/io/src/io.rinzu#L505).

```rinzu
error InvalidFileUtf8
```

### field payload

[source](../../sdk/io/src/io.rinzu#L506).

```rinzu
payload: { path: String }
```

## rinzu.io.InvalidReadLimit

error · [source](../../sdk/io/src/io.rinzu#L497).

```rinzu
error InvalidReadLimit
```

### field payload

[source](../../sdk/io/src/io.rinzu#L498).

```rinzu
payload: { maxBytes: Int }
```

## rinzu.io.ReadChunk

class · [source](../../sdk/io/src/io.rinzu#L76).

```rinzu
class ReadChunk
```

### field data

[source](../../sdk/io/src/io.rinzu#L77).

```rinzu
const data: ByteArray
```

### field eof

[source](../../sdk/io/src/io.rinzu#L78).

```rinzu
const eof: Bool
```

## rinzu.io.ReadLimitExceeded

error · [source](../../sdk/io/src/io.rinzu#L501).

```rinzu
error ReadLimitExceeded
```

### field payload

[source](../../sdk/io/src/io.rinzu#L502).

```rinzu
payload: { path: String, maxBytes: Int }
```

## rinzu.io.ReplaceReceipt

Checked type: `{bytesWritten:Int,cleanupErrors:List<FileOperationFailed>}`.

type-alias · [source](../../sdk/io/src/io.rinzu#L513).

```rinzu
type ReplaceReceipt = {
    bytesWritten: Int,
    cleanupErrors: List<FileOperationFailed>
};
```

## rinzu.io.close

Checked type: `async(File)->Int`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L397).

```rinzu
async fn close(file: File) -> Int
```

## rinzu.io.closeOwnerFiles

Checked type: `async()->Int`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L401).

```rinzu
async fn closeOwnerFiles() -> Int
```

## rinzu.io.flush

Checked type: `async(File)->Int`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L393).

```rinzu
async fn flush(file: File) -> Int
```

## rinzu.io.installTemporary

Checked type: `async(File,String)->Int`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L157).

```rinzu
async fn installTemporary(file: File, destination: String) -> Int
```

Atomically rename an open temporary file, preserving it after close.

## rinzu.io.liveBuffers

Checked type: `native()->Int`.

native-function · [source](../../sdk/io/src/io.rinzu#L67).

```rinzu
fn liveBuffers() -> Int symbol "rinzu_io_live_buffers";
```

## rinzu.io.liveFiles

Checked type: `native()->Int`.

native-function · [source](../../sdk/io/src/io.rinzu#L65).

```rinzu
fn liveFiles() -> Int symbol "rinzu_io_live_files";
```

## rinzu.io.liveOperations

Checked type: `native()->Int`.

native-function · [source](../../sdk/io/src/io.rinzu#L69).

```rinzu
fn liveOperations() -> Int symbol "rinzu_io_live_operations";
```

## rinzu.io.monotonicMillis

Checked type: `native()->Int`.

native-function · [source](../../sdk/io/src/io.rinzu#L59).

```rinzu
fn monotonicMillis() -> Int symbol "rinzu_io_monotonic";
```

## rinzu.io.openRead

Checked type: `async(String)->File`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L126).

```rinzu
async fn openRead(path: String) -> File
```

## rinzu.io.openTemporary

Checked type: `async(String)->File`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L136).

```rinzu
async fn openTemporary(template: String) -> File
```

Create a unique regular file with a template ending in XXXXXX.
close removes it unless installTemporary has physically completed.

## rinzu.io.openWrite

Checked type: `async(String)->File`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L130).

```rinzu
async fn openWrite(path: String) -> File
```

## rinzu.io.read

Checked type: `async(File,Int)->ReadChunk`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L199).

```rinzu
async fn read(file: File, maximum: Int) -> ReadChunk
```

## rinzu.io.readBytes

Checked type: `async(String,Int) throws(FileOperationFailed,InvalidReadLimit,ReadLimitExceeded)->ByteArray`.

Error contract: `throws(FileOperationFailed, InvalidReadLimit, ReadLimitExceeded)` (declared).

function · [source](../../sdk/io/src/io.rinzu#L712).

```rinzu
async fn readBytes(path: String, maxBytes: Int) throws(InvalidReadLimit, ReadLimitExceeded, FileOperationFailed)
    -> ByteArray
```

Read a regular file completely, up to the required byte limit.

## rinzu.io.readExact

Checked type: `async(File,Int) throws(Error)->Option<ByteArray>`.

Error contract: `throws(Error)` (declared).

function · [source](../../sdk/io/src/io.rinzu#L328).

```rinzu
async fn readExact(file: File, count: Int) throws(Error) -> Option<ByteArray>
```

Never read past the requested frame. The caller retains the open file.

## rinzu.io.readSize

Checked type: `fn(String)->Future<Int>`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L8).

```rinzu
fn readSize(path: String) -> Future<Int>
```

## rinzu.io.readText

Checked type: `async(String,Int) throws(FileOperationFailed,InvalidFileUtf8,InvalidReadLimit,ReadLimitExceeded)->String`.

Error contract: `throws(FileOperationFailed, InvalidFileUtf8, InvalidReadLimit, ReadLimitExceeded)` (declared).

function · [source](../../sdk/io/src/io.rinzu#L725).

```rinzu
async fn readText(path: String, maxBytes: Int) throws(
    InvalidReadLimit,
    ReadLimitExceeded,
    FileOperationFailed,
    InvalidFileUtf8
) -> String
```

Read and strictly decode a regular file as UTF-8, preserving its BOM, NULs and newlines.

## rinzu.io.readToEnd

Checked type: `async(File,Int) throws(Error)->Option<ByteArray>`.

Error contract: `throws(Error)` (declared).

function · [source](../../sdk/io/src/io.rinzu#L333).

```rinzu
async fn readToEnd(file: File, maxBytes: Int) throws(Error) -> Option<ByteArray>
```

Read to EOF with a byte limit. None means the limit was exceeded.

## rinzu.io.remove

Checked type: `async(String)->Int`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L438).

```rinzu
async fn remove(path: String) -> Int
```

## rinzu.io.rename

Checked type: `async(String,String)->Int`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L434).

```rinzu
async fn rename(from: String, to: String) -> Int
```

## rinzu.io.replaceBytes

Checked type: `async(String,ByteArray) throws(FileOperationFailed,InstallUncertain)->{bytesWritten:Int,cleanupErrors:List<FileOperationFailed>}`.

Error contract: `throws(FileOperationFailed, InstallUncertain)` (declared).

function · [source](../../sdk/io/src/io.rinzu#L771).

```rinzu
async fn replaceBytes(path: String, data: ByteArray) throws(FileOperationFailed, InstallUncertain) -> ReplaceReceipt
```

Atomically install the new bytes. The receipt includes any post-install cleanup errors.

## rinzu.io.replaceText

Checked type: `async(String,String) throws(FileOperationFailed,InstallUncertain)->{bytesWritten:Int,cleanupErrors:List<FileOperationFailed>}`.

Error contract: `throws(FileOperationFailed, InstallUncertain)` (declared).

function · [source](../../sdk/io/src/io.rinzu#L832).

```rinzu
async fn replaceText(path: String, text: String) throws(FileOperationFailed, InstallUncertain) -> ReplaceReceipt
```

Encode UTF-8 and atomically install the resulting bytes.

## rinzu.io.retainedControlBytes

Checked type: `native()->Int`.

native-function · [source](../../sdk/io/src/io.rinzu#L71).

```rinzu
fn retainedControlBytes() -> Int symbol "rinzu_io_retained_controls";
```

## rinzu.io.standardInput

Checked type: `async()->File`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L191).

```rinzu
async fn standardInput() -> File
```

## rinzu.io.standardOutput

Checked type: `async()->File`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L195).

```rinzu
async fn standardOutput() -> File
```

## rinzu.io.unixMillis

Checked type: `native()->Int`.

native-function · [source](../../sdk/io/src/io.rinzu#L63).

```rinzu
fn unixMillis() -> Int symbol "rinzu_io_unix";
```

## rinzu.io.uptimeNanos

Checked type: `native()->Int`.

native-function · [source](../../sdk/io/src/io.rinzu#L61).

```rinzu
fn uptimeNanos() -> Int symbol "rinzu_io_uptime_nanos";
```

## rinzu.io.write

Checked type: `async(File,ByteArray)->Int`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L234).

```rinzu
async fn write(file: File, data: ByteArray) -> Int
```

## rinzu.io.writeAll

Checked type: `async(File,ByteArray)->Int`.

Error contract: `throws(Error)` (inferred).

function · [source](../../sdk/io/src/io.rinzu#L259).

```rinzu
async fn writeAll(file: File, data: ByteArray) -> Int
```

## rinzu.io.writeChunks

Checked type: `async(File,ByteArray) throws(Error)->Int`.

Error contract: `throws(Error)` (declared).

function · [source](../../sdk/io/src/io.rinzu#L339).

```rinzu
async fn writeChunks(file: File, data: ByteArray) throws(Error) -> Int
```

Write an arbitrary ByteArray using bounded native requests. The caller owns
the file across all writes and decides when to flush or close it.
