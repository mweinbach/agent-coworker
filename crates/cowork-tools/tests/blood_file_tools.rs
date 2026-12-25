//! Cases shared with blood/file_tools. All files are temporary. The workspace path and native
//! separators in paths are the only values that get normalized.
#[path = "../../cowork-providers/tests/integration/blood_interop/shared.rs"]
#[allow(dead_code)]
mod shared;

use std::fs;
use std::time::{Duration, SystemTime};

use cowork_config::ProviderName;
use cowork_tools::{ToolExecutionContext, create_builtin_tools};
use serde_json::{Value, json};

/// Inputs from the TS parity and Rust integration tests, in one private workspace. A fixed mtime
/// makes newest-first truncation reproducible, and a .git folder never launches an actual program.
#[tokio::test]
async fn file_tools() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("home");
    let ws = root.join("work");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(ws.join(".git")).unwrap();
    let ctx = ToolExecutionContext::new_for_tests(home, ws.clone(), ProviderName::Openai, "test");
    let tools = create_builtin_tools(&ctx);
    let mut files = Vec::new();
    let wide: Vec<_> = "\u{feff}needle wide\r\n🌍\r\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    for (index, (path, input)) in [
        (".gitignore", b"ignored/\n*.log\n".as_slice()),
        (".hidden.rs", b"needle hidden\n"),
        ("ignored/sub.rs", b"needle ignored\n"),
        ("a.rs", b"needle top\n"),
        ("src/main.rs", b"before\nneedle found\nafter\n"),
        ("tools.log", b"needle log\n"),
        ("values.txt", b"1\nfound\n3\n4\n5\n6\nfound\n8"),
        ("wide.txt", wide.as_slice()),
        ("bad.txt", b"ab\xff\ncd\xf0\x9f"),
        ("nul.dat", b"needle\n\0needle\n"),
        ("attach.zip", b"PK"),
        ("video.mkv", b"binary media"),
        ("journal.txt", b"\xef\xbb\xbfheader\r\nfoo\r\nfoo\r\n"),
        ("deck.pptx", b"skipped in directory searches"),
    ]
    .into_iter()
    .enumerate()
    {
        let disk = ws.join(path);
        fs::create_dir_all(disk.parent().unwrap()).unwrap();
        fs::write(&disk, input).unwrap();
        fs::File::options()
            .write(true)
            .open(&disk)
            .unwrap()
            .set_modified(
                SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + index as u64),
            )
            .unwrap();
        files.push(json!({"name":path,"bytes":input}));
    }

    let mut calls = Vec::new();
    for (name, args) in [
        ("glob", json!({"pattern": "**/*.rs"})),
        ("glob", json!({"pattern": "**/*.rs", "maxResults": 1})),
        ("glob", json!({"cwd":"src","pattern":"*.rs"})),
        ("glob", json!({"pattern":".*.rs"})),
        ("glob", json!({"pattern":"{a,b}.rs"})),
        ("grep", json!({"pattern":"needle", "fileGlob":"*.rs"})),
        ("grep", json!({"pattern":"needle", "fileGlob":"*.log"})),
        ("grep", json!({"pattern":"needle", "fileGlob":"*.pptx"})),
        (
            "grep",
            json!({"pattern":"found", "path":"values.txt","contextLines":1}),
        ),
        (
            "grep",
            json!({"pattern":"^NEEDLE", "path":"wide.txt","caseSensitive":false}),
        ),
        ("grep", json!({"pattern":"needle", "path":"nul.dat"})),
        ("grep", json!({"pattern":"[0-9]+$","path":"values.txt"})),
        ("read", json!({"filePath":"src"})),
        ("read", json!({"filePath":"bad.txt"})),
        ("read", json!({"filePath":"nul.dat"})),
        ("read", json!({"filePath":"attach.zip"})),
        ("read", json!({"filePath":"video.mkv"})),
        (
            "read",
            json!({"filePath":"wide.txt", "columnOffset":3, "limit":1}),
        ),
        ("read", json!({"filePath":"wide.txt","offset":2})),
        (
            "edit",
            json!({"filePath":"journal.txt","oldString":"foo","newString":"bar"}),
        ),
        (
            "edit",
            json!({"filePath":"journal.txt","oldString":"foo","newString":"$&","replaceAll":true}),
        ),
        (
            "edit",
            json!({"filePath":"wide.txt","oldString":"needle wide\n","newString":"a🌍\n"}),
        ),
        (
            "write",
            json!({"filePath":"wide.txt","content":"🌍\n","mode":"append"}),
        ),
        (
            "write",
            json!({"filePath":"wide.txt","content":"One\nTwo\n"}),
        ),
        ("read", json!({"filePath":"wide.txt"})),
        (
            "edit",
            json!({"filePath":"deck.pptx","oldString":"a","newString":"b"}),
        ),
        ("write", json!({"filePath":"new.PDF","content":"not a pdf"})),
    ] {
        let answer = match tools[name]
            .execute(args.as_object().unwrap().clone(), &ctx)
            .await
        {
            Ok(o) => o.as_text().unwrap(),
            Err(e) => e.to_string(),
        }
        .replace(ws.to_str().unwrap(), "WORKSPACE");
        let after = if name == "write" || name == "edit" {
            let path = ws.join(args["filePath"].as_str().unwrap());
            fs::read(&path).ok()
        } else {
            None
        };
        calls.push(json!({"name":name,"args":args,"answer":answer,"after":after}));
    }
    shared::check_fixture(
        "file_tools",
        &[
            ("files", Value::Array(files)),
            ("calls", Value::Array(calls)),
        ],
    );
}
