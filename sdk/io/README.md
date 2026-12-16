# rinzu.io

Bundled binary file and standard-stream I/O for language 0.5 on macOS arm64 and x86_64 Linux. Import `rinzu.io` directly. Timers use `rinzu.timer`.

Use `readBytes` or `readText` with an explicit byte limit to read a whole file. `replaceBytes` and `replaceText` atomically install new contents and return a receipt containing any cleanup errors after installation.

Use async openRead/openWrite, read, write/writeAll, flush, and close. ReadChunk contains actual bytes and an EOF flag. Native operations are bounded to 64 KiB. Use `readExact(file, count)` for a fixed-size frame and `readToEnd(file, maxBytes)` for a bounded stream. Use `writeChunks(file, data)` to write a larger ByteArray in bounded requests. File handles belong to their acquiring Domain and physical Owner. Await active users and close in finally; cancellation waits for physical drain.

standardInput and standardOutput acquire owned binary stream handles. rename/remove and monotonicMillis/uptimeNanos/unixMillis support filesystem work and clocks. closeOwnerFiles explicitly drains the calling Owner's resources and requires control of that Owner's complete usage scope.

liveFiles, liveBuffers, liveOperations, and retainedControlBytes measure distinct SDK quantities. Retained diagnostic controls and whole-process memory are not equivalent to live files.

[Guide](../../docs/libraries/io.md) · [API reference](../../docs/reference/sdk-io.md) · [Source](src/io.rinzu)
