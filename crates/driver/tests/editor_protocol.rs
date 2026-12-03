#[path = "fixtures/catch_diagnostics.rs"]
mod catch_diagnostics;
#[path = "fixtures/frozen_cli.rs"]
mod frozen_cli;
use catch_diagnostics::SAVE;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "rinzu-editor-protocol-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("src")).unwrap();
        Self(root.canonicalize().unwrap())
    }
    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }
    fn package(&self) {
        self.file("rinzu.toml", "[package]\nname=\"edit\"\nlanguage=\"0.5\"\n");
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    id: u64,
}
impl Client {
    fn new(workspace: Option<&Path>) -> Self {
        let mut command = Command::new(frozen_cli::path());
        command.args(["editor", "--stdio"]);
        if let Some(workspace) = workspace {
            command.arg(workspace);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            id: 0,
        }
    }
    fn raw(&mut self, bytes: &[u8]) -> Value {
        let input = self.input.as_mut().unwrap();
        input.write_all(bytes).unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert!(
            self.output.read_line(&mut line).unwrap() > 0,
            "server exited"
        );
        serde_json::from_str(&line).unwrap()
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        let request = json!({"id":id,"method":method,"params":params});
        let response = self.raw(format!("{request}\n").as_bytes());
        assert_eq!(response["id"], id);
        assert_eq!(response["schema"], "rinzu-editor/1");
        response
    }
    fn ok(&mut self, method: &str, params: Value) -> Value {
        let response = self.request(method, params);
        assert!(response.get("error").is_none(), "{response:#}");
        response
    }
    fn open(&mut self, path: &Path, version: u64, text: &str) -> Value {
        self.ok("open", json!({"path":path,"version":version,"text":text}))
    }
    fn query(&mut self, method: &str, path: &Path, version: u64, position: Value) -> Value {
        self.ok(
            method,
            json!({"path":path,"version":version,"position":position,"includeDeclaration":true}),
        )
    }
    fn shutdown(&mut self) {
        self.ok("shutdown", json!({}));
        self.input.take();
        assert!(self.child.wait().unwrap().success());
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn position(text: &str, needle: &str) -> Value {
    let before = &text[..text.find(needle).unwrap()];
    json!({"line":before.bytes().filter(|b|*b==b'\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()})
}
fn labels(response: &Value) -> Vec<&str> {
    response["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect()
}

fn formatted(path: &Path, text: &str) -> String {
    rinzu_compiler::format_source(&rinzu_compiler::SourceFile::new(
        rinzu_compiler::FileId(1),
        path,
        text,
    ))
    .unwrap()
}

#[test]
fn syntax_diagnostics_keep_the_insertion_position_and_a_visible_range() {
    let fixture = Fixture::new();
    let path = fixture.file("syntax.rinzu", "fn main() {}\n");
    let statement = "    let message = \"😀\"";
    let text = format!("fn main() {{\r\n{statement}\r\n}}\r\n");
    let mut client = Client::new(None);
    client.ok(
        "open",
        json!({"path":path,"version":1,"text":text,"bom":true}),
    );
    let response = client.query("diagnostics", &path, 1, Value::Null);
    let diagnostic = &response["result"]["diagnostics"][0];
    let primary = &diagnostic["primary"];
    let column = statement.encode_utf16().count();
    let position = json!({"line":1,"character":column});
    let offset = text.find(statement).unwrap() + statement.len() + 3;
    assert_eq!(diagnostic["code"], "RZ0102");
    assert_eq!(primary["path"], json!(path));
    assert_eq!(primary["range"], json!({"start":position,"end":position}));
    assert_eq!(
        primary["originalBytes"],
        json!({"start":offset,"end":offset})
    );
    assert_eq!(
        primary["displayRange"],
        json!({"start":{"line":1,"character":column - 1},"end":position})
    );
    client.shutdown();
}

#[test]
fn catch_diagnostics_preserve_ranges_and_help_in_overlays() {
    let fixture = Fixture::new();
    let path = fixture.file("save.rinzu", "fn main() {}\n");
    let mut client = Client::new(None);
    client.open(&path, 1, SAVE);
    let response = client.query("diagnostics", &path, 1, Value::Null);
    let result = &response["result"];
    assert_eq!(
        result["diagnosticScopes"],
        json!([{"kind":"file","path":path,"indices":[0]}])
    );
    let diagnostic = &result["diagnostics"][0];
    assert_eq!(diagnostic["code"], "RZ0412");
    assert_eq!(
        diagnostic["primary"]["range"],
        json!({
            "start":{"line":16,"character":10},"end":{"line":16,"character":30}
        })
    );
    assert_eq!(
        diagnostic["primary"]["originalBytes"],
        json!({"start":255,"end":275})
    );
    assert_eq!(
        diagnostic["suggestions"],
        json!([{
            "applicability":"Explanation",
            "message":"match all Errors explicitly, or use `[first: WriteFailed, ...rest]` and handle the remaining Errors",
            "replacement":null
        }])
    );
    let secondary = diagnostic["secondary"].as_array().unwrap();
    assert_eq!(secondary.len(), 3);
    for (note, (line, end, start_byte, end_byte)) in
        secondary
            .iter()
            .zip([(14, 17, 228, 237), (5, 48, 76, 116), (8, 51, 145, 188)])
    {
        assert_eq!(note["location"]["path"], json!(path));
        assert_eq!(
            note["location"]["range"],
            json!({
                "start":{"line":line,"character":8},"end":{"line":line,"character":end}
            })
        );
        assert_eq!(
            note["location"]["originalBytes"],
            json!({"start":start_byte,"end":end_byte})
        );
    }

    let overlay = SAVE
        .replace("\n", "\r\n")
        .replace("catch [", "catch /* 日本😀 */\t[");
    client.ok(
        "change",
        json!({"path":path,"version":2,"text":overlay,"bom":true}),
    );
    let response = client.query("diagnostics", &path, 2, Value::Null);
    let diagnostic = &response["result"]["diagnostics"][0];
    let pattern = "[first: WriteFailed]";
    let byte = overlay.find(pattern).unwrap();
    let logical = position(&overlay, pattern);
    let character = logical["character"].as_u64().unwrap();
    assert_eq!(
        diagnostic["primary"]["range"],
        json!({
            "start":logical,"end":{"line":16,"character":character + pattern.len() as u64}
        })
    );
    assert_eq!(
        diagnostic["primary"]["scalarStart"],
        json!({"line":17,"column":character})
    );
    assert_eq!(
        diagnostic["primary"]["originalBytes"],
        json!({"start":byte+3,"end":byte+pattern.len()+3})
    );
    assert_eq!(
        diagnostic["secondary"][0]["location"]["range"],
        secondary[0]["location"]["range"]
    );
    client.shutdown();
}

#[test]
fn diagnostics_group_package_entry_and_unreferenced_buffers_including_empty_scopes() {
    let fixture = Fixture::new();
    let manifest = fixture.file(
        "app/rinzu.toml",
        "[package]\nname=\"app\"\nlanguage=\"0.5\"\n",
    );
    let main = fixture.file("app/src/main.rinzu", "fn main() { let n: Int = \"bad\"; }");
    let scratch = fixture.file("app/scratch.rinzu", "");
    let standalone = fixture.file("solo.rinzu", "fn main() {}");
    let mut client = Client::new(None);
    client.open(&main, 1, &std::fs::read_to_string(&main).unwrap());
    client.open(&scratch, 1, "fn test() { let n: Int = \"bad\"; }");
    client.open(&standalone, 1, "fn main() {}");
    let response = client.query("diagnostics", &scratch, 1, Value::Null);
    let result = &response["result"];
    assert_eq!(
        result["diagnosticScopes"],
        json!([
            {"kind":"package","path":manifest,"indices":[0]},
            {"kind":"file","path":scratch,"indices":[1]}
        ])
    );
    assert_eq!(result["diagnostics"][0]["primary"]["path"], json!(main));
    assert_eq!(result["diagnostics"][1]["primary"]["path"], json!(scratch));
    client.ok(
        "change",
        json!({"path":scratch,"version":2,"text":"fn test() {}"}),
    );
    let response = client.query("diagnostics", &scratch, 2, Value::Null);
    assert_eq!(
        response["result"]["diagnosticScopes"][1],
        json!({"kind":"file","path":scratch,"indices":[]})
    );
    client.ok("initialize", json!({"entry":standalone}));
    let response = client.query("diagnostics", &scratch, 2, Value::Null);
    assert_eq!(
        response["result"]["diagnosticScopes"],
        json!([
            {"kind":"entry","path":standalone,"indices":[]},
            {"kind":"file","path":scratch,"indices":[]}
        ])
    );
    client.shutdown();
}

#[test]
fn scope_indices_respect_the_global_diagnostics_limit() {
    let fixture = Fixture::new();
    fixture.package();
    let manifest = fixture.0.join("rinzu.toml");
    let errors = (0..257)
        .map(|i| format!("let value{i}: Int = \"bad\";\n"))
        .collect::<String>();
    fixture.file("src/main.rinzu", &format!("fn main() {{\n{errors}}}"));
    let scratch = fixture.file("scratch.rinzu", "");
    let mut client = Client::new(None);
    client.open(&scratch, 1, "fn test() { let n: Int = \"bad\"; }");
    let response = client.query("diagnostics", &scratch, 1, Value::Null);
    let result = &response["result"];
    assert_eq!(result["diagnostics"].as_array().unwrap().len(), 256);
    assert_eq!(result["omittedDiagnostics"], 2);
    assert_eq!(
        result["diagnosticScopes"],
        json!([
            {"kind":"package","path":manifest,"indices":(0..256).collect::<Vec<_>>(),"omitted":1},
            {"kind":"file","path":scratch,"indices":[],"omitted":1}
        ])
    );
    client.shutdown();
}

#[test]
fn unicode_lexical_errors_have_precise_editor_ranges() {
    let fixture = Fixture::new();
    fixture.package();
    let entry = fixture.file("src/main.rinzu", "fn main() {}");
    let mut client = Client::new(Some(&fixture.0));
    for (index, text) in [
        "fn main() { 😀; }",
        "fn main() { let x = b\"é\"; }",
        "fn main() { let x = \"\\😀\"; }",
    ]
    .into_iter()
    .enumerate()
    {
        let version = index as u64 + 1;
        if index == 0 {
            client.open(&entry, version, text);
        } else {
            client.ok(
                "change",
                json!({"path":entry,"version":version,"text":text}),
            );
        }
        let response = client.query("diagnostics", &entry, version, json!(null));
        let diagnostics = response["result"]["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{response:#}");
        let primary = &diagnostics[0]["primary"];
        assert_eq!(primary["fileLevel"], false, "{response:#}");
        assert_eq!(primary["range"]["start"]["line"], 0);
        let start = primary["range"]["start"]["character"].as_u64().unwrap();
        let end = primary["range"]["end"]["character"].as_u64().unwrap();
        assert!(end > start, "{response:#}");
        if index == 0 {
            assert_eq!((start, end), (12, 14));
        }
    }
    client.shutdown();
}

#[test]
fn future_replacement_ranges_match_the_cli_in_unsaved_unicode_buffers() {
    let fixture = Fixture::new();
    fixture.package();
    let entry = fixture.file("src/main.rinzu", "fn main() {}");
    let mut client = Client::new(Some(&fixture.0));
    let source = include_str!("../../compiler/tests/fixtures/invalid/future_replacement.rinzu");
    let unicode = format!(
        "\u{feff}{}",
        source
            .replace("    var state", "    let title = \"日本😀\"; var state")
            .replace("    state =", "    let cacheLabel = \"日本😀\"; state =")
            .replace(
                "        let result",
                "        let label = \"日本😀\"; let result"
            )
            .replace('\n', "\r\n")
    );
    for (version, text) in [(1, source), (2, unicode.as_str())] {
        if version == 1 {
            client.open(&entry, version, text);
        } else {
            client.ok(
                "change",
                json!({
                    "path":entry,
                    "version":version,
                    "text":text.strip_prefix('\u{feff}').unwrap(),
                    "bom":true,
                }),
            );
        }
        let response = client.query("diagnostics", &entry, version, json!(null));
        let diagnostics = response["result"]["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{response:#}");
        let diagnostic = &diagnostics[0];
        assert_eq!(diagnostic["code"], "RZ0406");
        assert_eq!(
            diagnostic["message"],
            "replacing `state` leaves the Future previously held in `state.pending` unobserved"
        );
        let secondary = diagnostic["secondary"].as_array().unwrap();
        assert_eq!(secondary.len(), 2, "{response:#}");
        assert_eq!(
            secondary[0]["message"],
            "`fetch()` creates the Future that can fail"
        );
        assert_eq!(
            secondary[1]["message"],
            "this `await` observes the replacement Future from `cached()`"
        );
        assert_eq!(
            diagnostic["suggestions"],
            json!([{
                "applicability": "Explanation",
                "message": "keep and await the original Future, or create it only on paths that can observe it",
                "replacement": null
            }])
        );

        fixture.file("refresh.rinzu", text);
        let cli = Command::new(frozen_cli::path())
            .current_dir(&fixture.0)
            .args(["check", "refresh.rinzu"])
            .output()
            .unwrap();
        assert_eq!(cli.status.code(), Some(1));
        let stderr = String::from_utf8(cli.stderr).unwrap();
        for (location, span, prefix) in [
            (
                &diagnostic["primary"],
                "state = { pending = cached() };",
                "",
            ),
            (&secondary[0]["location"], "fetch()", "  note: "),
            (&secondary[1]["location"], "await state.pending", "  note: "),
        ] {
            let start = text.rfind(span).unwrap();
            let before = &text[..start];
            let line = before.bytes().filter(|byte| *byte == b'\n').count();
            let line_prefix = before.rsplit('\n').next().unwrap();
            let character = line_prefix.encode_utf16().count();
            let column = line_prefix.chars().count() + 1;
            assert_eq!(location["fileLevel"], false);
            assert_eq!(location["path"], json!(entry));
            assert_eq!(
                location["originalBytes"],
                json!({"start":start,"end":start + span.len()})
            );
            assert_eq!(
                location["range"],
                json!({
                    "start":{"line":line,"character":character},
                    "end":{"line":line,"character":character + span.encode_utf16().count()},
                })
            );
            assert_eq!(
                location["scalarStart"],
                json!({"line":line+1,"column":column})
            );
            assert!(
                stderr.lines().any(|output| output
                    .starts_with(&format!("{prefix}refresh.rinzu:{}:{column}: ", line + 1))),
                "{stderr}"
            );
        }
    }
    assert_eq!(std::fs::read_to_string(entry).unwrap(), "fn main() {}");
    client.shutdown();
}

#[test]
fn explicit_unsaved_file_graph_uses_overlay_navigation_and_atomic_initialize() {
    let fixture = Fixture::new();
    fixture.file("rinzu.toml", "invalid nearby manifest must be ignored");
    let entry = fixture.0.join("entry.rinzu");
    let target = fixture.0.join("model.rinzu");
    let model = formatted(
        &target,
        "fn value()->Int{return 42;}fn hidden()->Int{return 9;}export value;",
    );
    fixture.file("model.rinzu", &model);
    let link = fixture.0.join("alias.rinzu");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let facade = fixture.0.join("src/facade.rinzu");
    let facade_text = formatted(
        &facade,
        "import \"../alias.rinzu\" as model;export model.value;",
    );
    fixture.file("src/facade.rinzu", &facade_text);
    let text = formatted(
        &entry,
        "import \"./src/facade.rinzu\" as api;import \"./model.rinzu\" as direct;fn main(){let a:Int=api.value();let b:Int=direct.value();}",
    );
    let mut client = Client::new(Some(&fixture.0));
    let initialized = client.ok("initialize", json!({"entry":entry}));
    assert_eq!(initialized["result"]["entry"], json!(entry));
    client.open(&entry, 1, &text);
    let valid = client.query("diagnostics", &entry, 1, json!(null));
    assert_eq!(valid["result"]["diagnostics"], json!([]), "{valid:#}");
    assert_eq!(valid["result"]["inputs"].as_array().unwrap().len(), 3);
    assert!(
        valid["result"]["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|input| input["path"] == json!(entry) && input["kind"] == "overlay")
    );
    let target_location = client.query("definition", &entry, 1, position(&text, "value()"));
    assert_eq!(
        target_location["result"]["locations"][0]["path"],
        json!(target)
    );
    let items = client.query("completion", &entry, 1, json!({"line":0,"character":0}));
    assert!(labels(&items).contains(&"api.value"));
    assert!(labels(&items).contains(&"direct.value"));
    assert!(!labels(&items).contains(&"direct.hidden"));
    client.open(&link, 1, &model);
    let references = client.query("references", &link, 1, position(&model, "value()"));
    let locations = references["result"]["locations"].as_array().unwrap();
    assert!(
        locations
            .iter()
            .filter(|location| location["path"] == json!(entry))
            .count()
            >= 2,
        "{references:#}"
    );
    let wrong = formatted(
        &target,
        "fn value()->String{return \"changed\";}export value;",
    );
    client.ok("change", json!({"path":link,"version":2,"text":wrong}));
    let errors = client.query("diagnostics", &entry, 1, json!(null));
    assert!(
        !errors["result"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(errors["result"]["syntaxOnly"], true);
    let restored = formatted(&target, "fn value()->Int{return 7;}export value;");
    client.ok("change", json!({"path":link,"version":3,"text":restored}));
    assert_eq!(
        client.query("diagnostics", &entry, 1, json!(null))["result"]["diagnostics"],
        json!([])
    );
    let generation = client.ok("initialize", json!({}))["generation"].clone();
    let rejected = client.request("initialize", json!({"workspace":null,"entry":fixture.0}));
    assert_eq!(rejected["error"]["code"], "InvalidPath");
    assert_eq!(rejected["generation"], generation);
    let preserved = client.ok("initialize", json!({}));
    assert_eq!(preserved["result"]["workspace"], json!(fixture.0));
    assert_eq!(preserved["result"]["entry"], json!(entry));
    client.ok("close", json!({"path":link,"version":3}));
    assert_eq!(
        client.query("diagnostics", &entry, 1, json!(null))["result"]["diagnostics"],
        json!([])
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), model);
    assert!(!entry.exists());
    client.shutdown();
}

#[test]
fn path_import_edits_keep_literal_escapes_and_distinct_aliases() {
    let fixture = Fixture::new();
    let path = fixture.0.join("src/imports.rinzu");
    let text = rinzu_compiler::format_source(&rinzu_compiler::SourceFile::new(
        rinzu_compiler::FileId(1),
        &path,
        r#"import rinzu.option as opt;import "./z.rinzu" as z;import "./same\u{2e}rinzu" as second;import "./same\u{2e}rinzu" as first;fn main(){}"#,
    ))
    .unwrap();
    let mut client = Client::new(None);
    client.open(&path, 1, &text);
    let result = client.query("organizeImports", &path, 1, json!(null));
    let edited = result["result"]["edits"][0]["newText"].as_str().unwrap();
    assert!(edited.contains(r#"import "./same\u{2e}rinzu" as first;"#));
    assert!(edited.contains(r#"import "./same\u{2e}rinzu" as second;"#));
    assert!(edited.find("as first").unwrap() < edited.find("as second").unwrap());
    assert!(edited.find("as second").unwrap() < edited.find("as z").unwrap());
    assert!(edited.find("as z").unwrap() < edited.find("import rinzu.option as opt;").unwrap());
    client.ok("change", json!({"path":path,"version":2,"text":edited}));
    assert_eq!(
        client.query("organizeImports", &path, 2, json!(null))["result"]["edits"],
        json!([]),
    );
    assert!(!path.exists());
    client.shutdown();
}

#[test]
fn unicode_diagnostics_bom_and_rich_secondary_locations_are_original_bytes() {
    let fixture = Fixture::new();
    let path = fixture.0.join("src/日本.rinzu");
    let text = "// 😀日本\r\nfn wrong()->Int{return \"😀\";}";
    let mut client = Client::new(None);
    client.ok(
        "open",
        json!({"path":path,"version":1,"text":text,"bom":true}),
    );
    let response = client.query("diagnostics", &path, 1, json!(null));
    let errors = response["result"]["diagnostics"].as_array().unwrap();
    assert!(!errors.is_empty());
    let d = errors.iter().find(|d| d["code"] == "RZ0301").unwrap();
    let primary = &d["primary"];
    let byte = primary["originalBytes"]["start"].as_u64().unwrap() as usize;
    let logical = byte - 3;
    let expected = position(text, &text[logical..]);
    assert_eq!(primary["range"]["start"], expected);
    assert_eq!(primary["path"], json!(path));
    assert_eq!(primary["fileLevel"], false);
    assert!(d["suggestions"].is_array());
    assert!(!path.exists());
    client.shutdown();
}

#[test]
fn discovers_sdk_packages_from_their_source_files() {
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../sdk")
        .canonicalize()
        .unwrap();
    let mut client = Client::new(None);

    // Log's Logger holds an imported rinzu.io.File, which needs the SDK graph.
    for name in ["json", "log"] {
        let package = sdk.join(name);
        let source = package.join(format!("src/{name}.rinzu"));
        let manifest = package.join("rinzu.toml");
        let text = std::fs::read_to_string(&source).unwrap();
        client.open(&source, 1, &text);

        let response = client.query("diagnostics", &source, 1, json!(null));
        let result = &response["result"];
        assert_eq!(result["diagnostics"], json!([]), "{name}: {response:#}");
        assert_eq!(result["syntaxOnly"], false, "{name}: {response:#}");
        assert_eq!(
            result["diagnosticScopes"],
            json!([{"kind":"package","path":manifest,"indices":[]}]),
            "{name}: {response:#}"
        );
        assert!(
            result["inputs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|input| input["path"] == json!(manifest) && input["kind"] == "disk-manifest"),
            "{name}: {response:#}"
        );
    }
    client.shutdown();
}

#[test]
fn standalone_library_resolves_file_and_sdk_imports_in_open_buffers() {
    let fixture = Fixture::new();
    let path = fixture.0.join("src/probe.rinzu");
    let helper = fixture.0.join("src/helper.rinzu");
    let text = r#"import "./helper.rinzu" as helper;
fn probe() -> Option<String> { return helper.readPath(); }"#;
    let helper_text = r#"import rinzu.process;
fn readPath() -> Option<String> { return rinzu.process.environment("PATH"); }
export readPath;"#;
    let mut client = Client::new(None);
    client.open(&path, 1, text);
    client.open(&helper, 1, helper_text);

    let response = client.query("diagnostics", &path, 1, Value::Null);
    let result = &response["result"];
    assert_eq!(result["diagnostics"], json!([]), "{response:#}");
    assert_eq!(result["syntaxOnly"], false);
    assert_eq!(
        result["diagnosticScopes"],
        json!([{"kind":"file","path":path,"indices":[]}])
    );
    let target = client.query("definition", &path, 1, position(text, "readPath()"));
    assert_eq!(target["result"]["locations"][0]["path"], json!(helper));

    let broken = helper_text.replace("environment(\"PATH\")", "environment(42)");
    client.ok("change", json!({"path":helper,"version":2,"text":broken}));
    let response = client.query("diagnostics", &path, 1, Value::Null);
    let diagnostic = &response["result"]["diagnostics"][0];
    assert_eq!(diagnostic["primary"]["path"], json!(helper), "{response:#}");
    assert_eq!(diagnostic["code"], "RZ0301", "{response:#}");
    client.shutdown();
}

#[test]
fn chooses_the_nearest_package_for_each_open_document() {
    let fixture = Fixture::new();
    fixture.package();
    let outer_text = "fn main() { missing(); }";
    let outer = fixture.file("src/main.rinzu", outer_text);
    fixture.file(
        "nested/rinzu.toml",
        "[package]\nname=\"nested\"\nlanguage=\"0.5\"\n",
    );
    let inner_text = "import model; fn main() { let n = model.value(); }";
    let inner = fixture.file("nested/src/main.rinzu", inner_text);
    fixture.file(
        "nested/src/model.rinzu",
        "fn value() -> Int { return 7; } export value;",
    );
    let mut client = Client::new(None);
    client.open(&outer, 1, outer_text);
    client.open(&inner, 1, inner_text);

    let response = client.query("diagnostics", &inner, 1, json!(null));
    assert_eq!(response["result"]["diagnostics"], json!([]), "{response:#}");
    let response = client.query("diagnostics", &outer, 1, json!(null));
    let diagnostics = response["result"]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{response:#}");
    assert_eq!(diagnostics[0]["code"], "RZ0202");
    assert_eq!(diagnostics[0]["message"], "unknown name `missing`");
    assert_eq!(diagnostics[0]["primary"]["path"], json!(outer));
    client.shutdown();
}

#[test]
fn unsaved_dependency_changes_definition_completions_and_invalid_code_recovery() {
    let fixture = Fixture::new();
    fixture.package();
    let main_text = "import model as m;fn main(){let n:Int=m.value();}";
    let main = fixture.file("src/main.rinzu", main_text);
    let dependency = fixture.file(
        "src/model.rinzu",
        "fn value()->String{return \"disk\";}fn hidden()->Int{return 4;}export value;",
    );
    let mut client = Client::new(Some(&fixture.0));
    client.open(&main, 1, main_text);
    assert!(
        !client.query("diagnostics", &main, 1, json!(null))["result"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    client.open(
        &dependency,
        1,
        "fn value()->Int{return 3;}fn hidden()->Int{return 4;}export value;",
    );
    let valid = client.query("diagnostics", &main, 1, json!(null));
    assert_eq!(valid["result"]["diagnostics"], json!([]));
    assert_eq!(valid["result"]["syntaxOnly"], false);
    let target = client.query("definition", &main, 1, position(main_text, "value()"));
    assert_eq!(target["result"]["locations"][0]["path"], json!(dependency));
    let items = client.query("completion", &main, 1, json!({"line":0,"character":0}));
    assert!(labels(&items).contains(&"m.value"));
    assert!(!labels(&items).contains(&"m.hidden"));
    assert!(!labels(&items).contains(&"model.value"));
    let again = client.query("diagnostics", &main, 1, json!(null));
    assert_eq!(again["result"]["parseCache"]["misses"], 0);
    assert!(again["result"]["parseCache"]["hits"].as_u64().unwrap() >= 2);
    client.ok(
        "change",
        json!({"path":dependency,"version":2,"text":"fn value( {"}),
    );
    let invalid = client.query("definition", &main, 1, position(main_text, "value()"));
    assert_eq!(invalid["result"]["syntaxOnly"], true);
    assert_eq!(invalid["result"]["locations"], json!([]));
    client.ok(
        "change",
        json!({"path":dependency,"version":3,"text":"fn value()->Int{return 8;}export value;"}),
    );
    assert_eq!(
        client.query("diagnostics", &main, 1, json!(null))["result"]["diagnostics"],
        json!([])
    );
    client.ok("close", json!({"path":dependency,"version":3}));
    assert!(
        !client.query("diagnostics", &main, 1, json!(null))["result"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        std::fs::read_to_string(dependency)
            .unwrap()
            .contains("String")
    );
    client.shutdown();
}

#[test]
fn recursive_sdk_overlay_has_public_navigation_and_manifest_receipts() {
    let fixture = Fixture::new();
    fixture.file(
        "rinzu.toml",
        "[package]\nname=\"edit\"\nlanguage=\"0.5\"\n[dependencies]\nmodel={path=\"model\"}\n",
    );
    fixture.file("model/rinzu.toml","[package]\nname=\"model\"\nlanguage=\"0.5\"\nkind=\"sdk\"\nentry=\"src/model.rinzu\"\n[dependencies]\nbase={path=\"../base\"}\n");
    fixture.file(
        "base/rinzu.toml",
        "[package]\nname=\"base\"\nlanguage=\"0.5\"\nkind=\"sdk\"\nentry=\"src/base.rinzu\"\n",
    );
    let base = fixture.file(
        "base/src/base.rinzu",
        "fn value()->String{return \"old\";}export value;",
    );
    let model = fixture.file(
        "model/src/model.rinzu",
        "import base as dep;type Producer=fn () nothrow->Int;fn value()->Int{return dep.value();}fn hidden()->Int{return 7;}export Producer;export value;",
    );
    let main_text =
        "import model as m;fn main(){let producer:m.Producer=m.value;let n=producer();}";
    let main = fixture.file("src/main.rinzu", main_text);
    let mut client = Client::new(Some(&fixture.0));
    client.open(&main, 1, main_text);
    client.open(&base, 1, "fn value()->Int{return 42;}export value;");
    let response = client.query("diagnostics", &main, 1, json!(null));
    assert_eq!(response["result"]["diagnostics"], json!([]), "{response:#}");
    assert_eq!(
        response["result"]["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "disk-manifest")
            .count(),
        3
    );
    for name in ["Producer", "value;"] {
        let target = client.query("definition", &main, 1, position(main_text, name));
        assert_eq!(target["result"]["locations"][0]["path"], json!(model));
    }
    let items = client.query("completion", &main, 1, json!({"line":0,"character":0}));
    assert!(labels(&items).contains(&"m.Producer"));
    assert!(labels(&items).contains(&"m.value"));
    assert!(!labels(&items).contains(&"m.hidden"));
    client.shutdown();
}

#[test]
fn generic_closure_shadowing_references_exclude_comments_and_literals() {
    let fixture = Fixture::new();
    let path = fixture.0.join("src/loose.rinzu");
    let text = "fn id<T>(a:T)->T{return a;}fn test()->Int{let item:Int=7;let read=fn(item:Int)->Int{return item;};let capture=fn()->Int{return item;};let text=\"item\";return id<Int>(read(capture()));}// item\n";
    let mut client = Client::new(None);
    client.open(&path, 1, text);
    assert_eq!(
        client.query("diagnostics", &path, 1, json!(null))["result"]["diagnostics"],
        json!([])
    );
    let captured = client.query("definition", &path, 1, position(text, "item;};let text"));
    assert_eq!(
        captured["result"]["locations"][0]["originalBytes"]["start"],
        text.find("item:Int=7").unwrap()
    );
    let shadow = client.query("definition", &path, 1, position(text, "item;};let capture"));
    assert_eq!(
        shadow["result"]["locations"][0]["originalBytes"]["start"],
        text.find("fn(item:Int)").unwrap() + 3
    );
    let references = client.query("references", &path, 1, position(text, "item:Int=7"));
    let locations = references["result"]["locations"].as_array().unwrap();
    assert_eq!(locations.len(), 2, "{references:#}");
    assert!(
        locations
            .iter()
            .all(|l| l["originalBytes"]["start"].as_u64().unwrap()
                < (text.find("let text").unwrap() as u64))
    );
    let generic = client.query("definition", &path, 1, position(text, "id<Int>"));
    assert_eq!(
        generic["result"]["locations"][0]["originalBytes"]["start"],
        3
    );
    let end = client.query("completion", &path, 1, json!({"line":1,"character":0}));
    assert!(labels(&end).contains(&"id"));
    assert!(!labels(&end).contains(&"read"));
    client.shutdown();
}

#[test]
fn format_and_import_edits_preserve_comments_bom_literals_and_are_idempotent() {
    let fixture = Fixture::new();
    let path = fixture.0.join("src/format.rinzu");
    let text = "// 頭😀\r\nimport z; import a; import z;\r\n// 保持\r\nimport c;\r\nfn f(){let raw=r##\"a\r\n\0\"##;let value=f\"日本-{1}\";}";
    let mut client = Client::new(None);
    client.ok(
        "open",
        json!({"path":path,"version":1,"text":text,"bom":true}),
    );
    let organized = client.query("organizeImports", &path, 1, json!(null));
    let next = organized["result"]["edits"][0]["newText"].as_str().unwrap();
    assert!(
        next.contains("import a;\r\nimport z;\r\n// 保持\r\nimport c;"),
        "{next:?}"
    );
    assert!(next.contains("r##\"a\r\n\0\"##"));
    assert!(!next.starts_with('\u{feff}'));
    client.ok("change", json!({"path":path,"version":2,"text":next}));
    assert_eq!(
        client.query("organizeImports", &path, 2, json!(null))["result"]["edits"],
        json!([])
    );
    let formatted = client.query("format", &path, 2, json!(null));
    let formatted = formatted["result"]["edits"][0]["newText"].as_str().unwrap();
    assert!(formatted.contains("// 頭😀"));
    assert!(formatted.contains("r##\"a\r\n\0\"##"));
    client.ok("change", json!({"path":path,"version":3,"text":formatted}));
    assert_eq!(
        client.query("format", &path, 3, json!(null))["result"]["edits"],
        json!([])
    );
    client.ok(
        "change",
        json!({"path":path,"version":4,"text":"fn invalid( {"}),
    );
    assert_eq!(
        client.query("format", &path, 4, json!(null))["result"]["edits"],
        json!([])
    );
    assert_eq!(
        client.query("organizeImports", &path, 4, json!(null))["result"]["edits"],
        json!([])
    );
    assert!(!path.exists());
    client.shutdown();
}

#[test]
fn rename_virtual_buffers_disk_refresh_and_invalid_utf8_are_explicit() {
    let fixture = Fixture::new();
    fixture.package();
    let text = "import old;fn main(){let n=old.value();}";
    let main = fixture.file("src/main.rinzu", text);
    let old = fixture.file("src/old.rinzu", "fn value()->Int{return 1;}export value;");
    let new = fixture.0.join("src/new.rinzu");
    let mut client = Client::new(Some(&fixture.0));
    client.open(&main, 1, text);
    client.open(&old, 1, "fn value()->Int{return 2;}export value;");
    client.ok("close", json!({"path":old,"version":1}));
    std::fs::rename(&old, &new).unwrap();
    client.open(&new, 1, "fn value()->Int{return 2;}export value;");
    let changed = "import new;fn main(){let n=new.value();}";
    client.ok("change", json!({"path":main,"version":2,"text":changed}));
    client.ok("refresh", json!({}));
    assert_eq!(
        client.query("definition", &main, 2, position(changed, "value()"))["result"]["locations"]
            [0]["path"],
        json!(new)
    );
    client.ok("close", json!({"path":new,"version":1}));
    std::fs::write(&new, [0xef, 0xbb, 0xbf, b'a', 0xff]).unwrap();
    client.ok("refresh", json!({}));
    let invalid = client.query("diagnostics", &main, 2, json!(null));
    let d = invalid["result"]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "RZ0001")
        .unwrap();
    assert_eq!(d["primary"]["path"], json!(new));
    assert_eq!(d["primary"]["fileLevel"], true);
    assert_eq!(d["primary"]["originalBytes"]["start"], 4);
    client.shutdown();
}

#[test]
fn stale_versions_invalid_positions_frames_and_limits_recover_without_mutation() {
    let fixture = Fixture::new();
    let path = fixture.0.join("src/a.rinzu");
    let mut client = Client::new(None);
    let text = "// 😀\nfn f(){}";
    let opened = client.open(&path, 10, text);
    let generation = opened["generation"].clone();
    for method in ["change", "close", "diagnostics"] {
        let response = client.request(method, json!({"path":path,"version":9,"text":"bad"}));
        assert_eq!(response["error"]["code"], "ContentModified");
        assert_eq!(response["generation"], generation);
    }
    let surrogate = client.request(
        "completion",
        json!({"path":path,"version":10,"position":{"line":0,"character":4}}),
    );
    assert_eq!(surrogate["error"]["code"], "InvalidPosition");
    assert_eq!(client.raw(b"not JSON\n")["error"]["code"], "ParseError");
    assert_eq!(
        client.request("unknown", json!({}))["error"]["code"],
        "MethodNotFound"
    );
    let too_big = "x".repeat(1024 * 1024 + 1);
    assert_eq!(
        client.request("change", json!({"path":path,"version":11,"text":too_big}))["error"]["code"],
        "LimitExceeded"
    );
    let mut huge = vec![b' '; 8 * 1024 * 1024 + 1];
    huge.push(b'\n');
    assert_eq!(client.raw(&huge)["error"]["code"], "LimitExceeded");
    for i in 1..32 {
        client.open(&fixture.0.join(format!("src/{i}.rinzu")), 1, "fn f(){}");
    }
    assert_eq!(
        client.request(
            "open",
            json!({"path":fixture.0.join("src/extra.rinzu"),"version":1,"text":"fn f(){}"})
        )["error"]["code"],
        "LimitExceeded"
    );
    assert_eq!(
        client.query("diagnostics", &path, 10, json!(null))["result"]["diagnostics"],
        json!([])
    );
    client.shutdown();
}

#[test]
fn eof_and_invalid_cli_usage_exit_with_the_expected_status() {
    let output = Command::new(frozen_cli::path())
        .args(["editor", "--stdio"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    let output = Command::new(frozen_cli::path())
        .arg("editor")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--stdio"));
}

#[test]
fn imported_collection_modules_offer_qualified_completions() {
    let fixture = Fixture::new();
    fixture.package();
    let source = "import rinzu.list;\nimport rinzu.map as maps;\nimport rinzu.option as opt;\nfn main() { let count = rinzu.list.length([1]); let value = opt.getOrElse(Option<Int>.Some(value: count), fn () -> Int { return 0; }); }\n";
    let entry = fixture.file("src/main.rinzu", source);
    let mut client = Client::new(Some(&fixture.0));
    client.open(&entry, 1, source);
    let response = client.query("completion", &entry, 1, position(source, "let count"));
    let items = labels(&response);
    assert!(items.contains(&"rinzu.list.map"), "{response:#}");
    assert!(items.contains(&"maps.DuplicateKey"), "{response:#}");
    assert!(items.contains(&"opt.getOrElse"), "{response:#}");
    assert!(!items.contains(&"rinzu.map.DuplicateKey"));
    assert!(!items.contains(&"listLength"));
    client.shutdown();
}

#[test]
fn rz0414_uses_the_edited_propagation_site_and_original_contract_coordinates() {
    let fixture = Fixture::new();
    let path = fixture.file("src/編集中 の例.rinzu", "fn main() {}\n");
    let text = concat!(
        "error E {}\r\n",
        "fn boundary(load: fn () throws(E) -> Int) nothrow -> Int {\r\n",
        "    try { let preview = load(); } catch failures {}\r\n",
        "    let label = \"😀\"; return load();\r\n",
        "}\r\n",
        "fn main() {}\r\n",
    );
    let mut client = Client::new(None);
    client.ok(
        "open",
        json!({"path":path,"version":1,"text":text,"bom":true}),
    );
    let response = client.query("diagnostics", &path, 1, json!(null));
    let diagnostics = response["result"]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{response:#}");
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic["code"], "RZ0414");
    assert_eq!(
        diagnostic["message"],
        "E can escape `boundary`, which declares `nothrow`"
    );
    for (location, offset, length) in [
        (
            &diagnostic["primary"],
            text.rfind("load()").unwrap(),
            "load()".len(),
        ),
        (
            &diagnostic["secondary"][0]["location"],
            text.find("nothrow").unwrap(),
            "nothrow".len(),
        ),
    ] {
        let before = &text[..offset];
        let line = before.bytes().filter(|&byte| byte == b'\n').count();
        let on_line = before.rsplit('\n').next().unwrap();
        let utf16 = on_line.encode_utf16().count();
        assert_eq!(
            *location,
            json!({
                "path":path,
                "range":{"start":{"line":line,"character":utf16},"end":{"line":line,"character":utf16+length}},
                "scalarStart":{"line":line+1,"column":on_line.chars().count()+1},
                "originalBytes":{"start":offset+3,"end":offset+length+3},
                "fileLevel":false
            })
        );
    }
    assert_eq!(diagnostic["secondary"].as_array().unwrap().len(), 1);
    assert_eq!(
        diagnostic["secondary"][0]["message"],
        "`boundary` declares `nothrow` here"
    );
    assert_eq!(
        diagnostic["suggestions"][0]["message"],
        "recover the Error from this call, or use `throws(E)` if callers should handle it"
    );

    let fixed = text.replace("return load();", "return 0;");
    client.ok("change", json!({"path":path,"version":2,"text":fixed}));
    let response = client.query("diagnostics", &path, 2, json!(null));
    assert_eq!(response["result"]["diagnostics"], json!([]));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "fn main() {}\n");
    client.shutdown();
}

fn hover_point(text: &str, marker: &str, advance: usize) -> Value {
    let byte = text.find(marker).expect("hover marker") + advance;
    let prefix = &text[..byte];
    json!({
        "line": prefix.bytes().filter(|byte| *byte == b'\n').count(),
        "character": prefix.rsplit('\n').next().unwrap().encode_utf16().count(),
    })
}

#[test]
fn diagnostics_can_prepare_hover_for_the_current_document_version() {
    let fixture = Fixture::new();
    let text = "fn main() { let value = 42; }\n";
    let path = fixture.file("main.rinzu", text);
    let other_text = "fn helper() {}\n";
    let other = fixture.file("other.rinzu", other_text);
    let mut client = Client::new(None);
    client.open(&path, 1, text);
    client.open(&other, 1, other_text);
    let diagnostics = client.ok(
        "diagnostics",
        json!({"path":path,"version":1,"prepareHover":true}),
    );
    assert_eq!(diagnostics["result"]["diagnostics"], json!([]));
    client.ok("diagnostics", json!({"path":other,"version":1}));

    let hover = client.query("hover", &path, 1, hover_point(text, "value", 0));
    assert_eq!(hover["result"]["hoverCache"], "hit");
    assert_eq!(hover["result"]["hover"]["valueType"], "Int");

    let edited = text.replace("42", "\"updated\"");
    client.ok("change", json!({"path":path,"version":2,"text":edited}));
    let hover = client.query("hover", &path, 2, hover_point(&edited, "value", 0));
    assert_eq!(hover["result"]["hoverCache"], "miss");
    assert_eq!(hover["result"]["hover"]["valueType"], "String");
    client.shutdown();
}

#[test]
fn hover_can_show_checked_types_before_future_observation_is_validated() {
    let fixture = Fixture::new();
    fixture.package();
    let text = r#"
error Failed {}
async fn fail() -> Int { throw Failed(message: "failure"); }
async fn main() { let abandoned = fail(); let value = 42; }
"#;
    let path = fixture.file("src/main.rinzu", text);
    let mut client = Client::new(None);
    client.open(&path, 1, text);
    let point = hover_point(text, "value", 0);

    let hover = client.query("hover", &path, 1, point.clone());
    assert_eq!(hover["result"]["hover"]["resolution"], "checked");
    assert_eq!(hover["result"]["hover"]["valueType"], "Int");

    let diagnostics = client.ok(
        "diagnostics",
        json!({"path":path,"version":1,"prepareHover":true}),
    );
    assert!(
        diagnostics["result"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "RZ0406"),
        "{diagnostics:#?}"
    );
    let hover = client.query("hover", &path, 1, point);
    assert_eq!(hover["result"]["hover"]["valueType"], "Int");
    client.shutdown();
}

#[test]
fn hover_shows_sdk_aliases_and_await_flow_from_the_current_snapshot() {
    let fixture = Fixture::new();
    fixture.file("rinzu.toml", "[package]\nname=\"hover_app\"\nlanguage=\"0.5\"\n[dependencies]\n\"example.callbacks\"={path=\"callbacks\"}\n");
    fixture.file("callbacks/rinzu.toml", "[package]\nname=\"example.callbacks\"\nkind=\"sdk\"\nlanguage=\"0.5\"\nentry=\"src/callbacks.rinzu\"\n");
    let sdk = r#"
error InvalidPort {}
type PortValidator = fn (Int) throws(InvalidPort) -> Int;
fn apply(validate: PortValidator, value: Int) throws(InvalidPort) -> Int { return value; }
export InvalidPort;
export PortValidator;
export apply;
"#;
    let dependency = fixture.file("callbacks/src/callbacks.rinzu", sdk);
    let text = r#"import example.callbacks as cb;

error ReadFailed {}
fn validate(port: Int) nothrow -> Int { return port; }
async fn readPort() throws(ReadFailed) -> Int { return 8080; }
fn start() nothrow -> Future<Int> { return readPort(); }

async fn main() {
    let validator: cb.PortValidator = validate;
    try {
        let waiting = start();
        let caption = "日本語🙂"; let port = await waiting;
        let checked = cb.apply(validator, port);
        let invoked = validator(port);
    }
    catch [cb.InvalidPort, ...invalid] {}
    catch [ReadFailed, ...unread] {}
}
"#
    .replace('\n', "\r\n");
    let path = fixture.file("src/main.rinzu", &format!("\u{feff}{text}"));
    let mut client = Client::new(Some(&fixture.0));
    assert!(
        client.ok("initialize", json!({}))["result"]["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("hover"))
    );
    client.ok(
        "open",
        json!({"path":path,"version":3,"text":text,"bom":true}),
    );
    let query = |client: &mut Client, marker: &str, advance| {
        client.query("hover", &path, 3, hover_point(&text, marker, advance))["result"].clone()
    };
    let start = std::time::Instant::now();
    let awaited = query(&mut client, "await waiting", 0);
    let cold = start.elapsed();
    assert_eq!(awaited["hoverCache"], "miss");
    assert_eq!(awaited["hover"]["kind"], "await", "{awaited:#}");
    assert_eq!(
        awaited["hover"]["target"]["range"]["start"],
        hover_point(&text, "await waiting", 0)
    );
    assert_eq!(
        awaited["hover"]["target"]["range"]["end"],
        hover_point(&text, "await waiting", 5)
    );
    assert_eq!(awaited["hover"]["valueType"], "Int");
    assert_eq!(awaited["hover"]["operandType"], "Future<Int>");
    assert_eq!(
        awaited["hover"]["effects"],
        json!([
            {"phase":"await","basis":"flow","bound":{"kind":"finite","types":["ReadFailed"]}}
        ])
    );
    let start = std::time::Instant::now();
    let apply = query(&mut client, "cb.apply", 3);
    let warm = start.elapsed();
    eprintln!("SDK hover cold {cold:?}, warm {warm:?}");
    assert_eq!(apply["hoverCache"], "hit");
    assert_eq!(
        apply["hover"]["signature"],
        "fn cb.apply(validate: cb.PortValidator, value: Int) throws(cb.InvalidPort) -> Int"
    );
    assert_eq!(apply["hover"]["definition"]["path"], json!(dependency));
    assert_eq!(
        apply["hover"]["effects"][0]["bound"]["types"],
        json!(["cb.InvalidPort"])
    );

    let alias = query(&mut client, "cb.PortValidator", 3);
    assert_eq!(
        alias["hover"]["signature"],
        "type cb.PortValidator = fn (Int) throws(cb.InvalidPort) -> Int"
    );
    let validator = query(&mut client, "validator, port", 0);
    assert_eq!(validator["hover"]["valueType"], "cb.PortValidator");
    assert_eq!(
        validator["hover"]["effects"][0]["bound"]["types"],
        json!(["cb.InvalidPort"]),
        "{validator:#}"
    );
    let invocation = query(&mut client, "validator(port)", 0);
    assert_eq!(
        invocation["hover"]["effects"][0]["bound"]["types"],
        json!(["cb.InvalidPort"]),
        "{invocation:#}"
    );
    let factory = query(&mut client, "start();", 0);
    assert_eq!(factory["hover"]["effects"][0]["bound"]["kind"], "none");

    std::fs::write(
        &dependency,
        sdk.replace("value: Int) throws(InvalidPort)", "value: Int) nothrow"),
    )
    .unwrap();
    let updated = query(&mut client, "cb.apply", 3);
    assert_eq!(updated["hoverCache"], "miss");
    assert_eq!(updated["hover"]["effects"][0]["bound"]["kind"], "none");

    let broken = text.replace("let caption = ", "let caption: Int = ");
    client.ok("change", json!({"path":path,"version":4,"text":broken}));
    let stale = client.request(
        "hover",
        json!({"path":path,"version":3,"position":hover_point(&text,"start();",0)}),
    );
    assert_eq!(stale["error"]["code"], "ContentModified");
    let syntax = client.query("hover", &path, 4, hover_point(&broken, "start();", 0));
    assert_eq!(
        syntax["result"]["hover"]["resolution"], "syntax",
        "{syntax:#}"
    );
    assert!(syntax["result"]["hover"].get("effects").is_none());
    let no_await = client.query("hover", &path, 4, hover_point(&broken, "await waiting", 0));
    assert!(no_await["result"]["hover"].is_null());
    client.shutdown();
}

#[test]
fn hover_keeps_generic_instantiations_distinct_and_uses_the_smallest_token() {
    let fixture = Fixture::new();
    let text = r#"
fn id<T>(value: T) nothrow -> T {
    let saved = value;
    return saved;
}
fn wrap(value: Int) nothrow -> Int { return value; }
fn main() {
    let a = wrap(id<Int>(1));
    let b = id<String>("🙂");
}
"#;
    let file = fixture.file("main.rinzu", text);
    let mut client = Client::new(None);
    client.ok("initialize", json!({"entry":file}));
    client.open(&file, 1, text);
    let query = |client: &mut Client, marker| {
        client.query("hover", &file, 1, hover_point(text, marker, 0))["result"]["hover"].clone()
    };
    assert_eq!(query(&mut client, "id<Int>")["valueType"], "Int");
    assert_eq!(query(&mut client, "id<String>")["valueType"], "String");
    assert_eq!(
        query(&mut client, "saved =")["variesBySpecialization"],
        true
    );
    assert_eq!(query(&mut client, "wrap(id")["label"], "wrap");
    client.shutdown();
}

#[test]
fn hover_separates_operand_errors_and_distinguishes_open_empty_and_unknown_bounds() {
    let fixture = Fixture::new();
    let text = r#"
error InputFailed {}
error ReadFailed {}
fn input() throws(InputFailed) -> Bool { return true; }
async fn read(flag: Bool) throws(ReadFailed) -> Int { return 1; }
async fn empty() nothrow -> Int { return 2; }
async fn observe(pending: Future<Int>) throws(Error) -> Int { return await pending; }
async fn main() {
    try { let value = await read(input()); }
    catch errors {}
    let clean = await empty();
    if false { let unreachable = await read(true); }
}
"#;
    let path = fixture.file("main.rinzu", text);
    let mut client = Client::new(None);
    client.ok("initialize", json!({"entry":path}));
    client.open(&path, 1, text);
    let query = |client: &mut Client, marker| {
        client.query("hover", &path, 1, hover_point(text, marker, 0))["result"]["hover"].clone()
    };
    let awaiting = query(&mut client, "await read(input())");
    assert_eq!(
        awaiting["effects"][0]["bound"]["types"],
        json!(["ReadFailed"]),
        "{awaiting:#}"
    );
    let read = query(&mut client, "read(input())");
    assert_eq!(read["valueType"], "Future<Int>");
    assert_eq!(
        read["effects"],
        json!([
            {"phase":"call","basis":"language","bound":{"kind":"none"}},
            {"phase":"future","basis":"declared","bound":{"kind":"finite","types":["ReadFailed"]}}
        ])
    );
    assert_eq!(
        query(&mut client, "input());")["effects"][0]["bound"]["types"],
        json!(["InputFailed"])
    );
    assert_eq!(
        query(&mut client, "await pending")["effects"][0]["bound"]["kind"],
        "open"
    );
    assert_eq!(
        query(&mut client, "await empty()")["effects"][0]["bound"]["kind"],
        "none"
    );
    assert_eq!(
        query(&mut client, "await read(true)")["effects"][0]["bound"]["kind"],
        "unknown"
    );
    client.shutdown();
}

#[cfg(unix)]
#[test]
fn hover_rechecks_sdk_resolution_after_a_symlink_changes() {
    let fixture = Fixture::new();
    fixture.file("rinzu.toml", "[package]\nname=\"hover_app\"\nlanguage=\"0.5\"\n[dependencies]\n\"example.lib\"={path=\"selected\"}\n");
    for (folder, declaration) in [
        ("first", "fn value() nothrow -> Int { return 1; }"),
        ("second", "fn value() nothrow -> String { return \"new\"; }"),
    ] {
        fixture.file(&format!("{folder}/rinzu.toml"), "[package]\nname=\"example.lib\"\nkind=\"sdk\"\nlanguage=\"0.5\"\nentry=\"src/lib.rinzu\"\n");
        fixture.file(
            &format!("{folder}/src/lib.rinzu"),
            &format!("{declaration}\nexport value;\n"),
        );
    }
    let link = fixture.0.join("selected");
    std::os::unix::fs::symlink("first", &link).unwrap();
    let text = "import example.lib as lib; fn main() { let value = lib.value(); }";
    let path = fixture.file("src/main.rinzu", text);
    let mut client = Client::new(Some(&fixture.0));
    client.open(&path, 1, text);
    let query = |client: &mut Client| {
        client.query("hover", &path, 1, hover_point(text, "lib.value", 4))["result"].clone()
    };
    assert_eq!(query(&mut client)["hover"]["valueType"], "Int");
    assert_eq!(query(&mut client)["hoverCache"], "hit");
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("second", &link).unwrap();
    let changed = query(&mut client);
    assert_eq!(changed["hoverCache"], "miss");
    assert_eq!(changed["hover"]["valueType"], "String");
    client.shutdown();
}
