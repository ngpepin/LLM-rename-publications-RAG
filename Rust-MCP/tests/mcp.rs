use serde_json::{Value, json};

#[test]
fn native_epub_preview_and_apply() {
    use std::{
        io::{BufRead, BufReader, Read},
        net::TcpListener,
    };
    let tmp = tempfile::tempdir().unwrap();
    let books = tmp.path().join("books");
    std::fs::create_dir(&books).unwrap();
    let source = books.join("unknown.epub");
    let mut z = zip::ZipWriter::new(std::fs::File::create(&source).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, data) in [
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        (
            "book.opf",
            r#"<package><metadata><title>Rust Programming</title><creator>Jane Smith</creator><date>2024</date><identifier>9780306406157</identifier></metadata><manifest><item id="front" href="front.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="front"/></spine></package>"#,
        ),
        (
            "front.xhtml",
            "<html><body><h1>Rust Programming</h1><p>Jane Smith</p><p>Copyright 2024</p><p>ISBN (EPUB): 9780306406157</p></body></html>",
        ),
    ] {
        z.start_file(name, options).unwrap();
        z.write_all(data.as_bytes()).unwrap();
    }
    z.finish().unwrap();
    let original = std::fs::read(&source).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let server = std::thread::spawn(move || {
        for attempt in 0..3 {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let req: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(req["response_format"]["type"], "json_schema");
            let mut metadata = json!({"status":"identified","title":"Rust Programming","original_title":"Rust Programming","title_language":"en","authors":["Jane Smith"],"contributor_role":"author","edition":null,"volume":null,"year":"2024","isbn":"9780306406157","sources":{"title":["EPUB_METADATA"],"authors":["EPUB_METADATA"],"edition":[],"volume":[],"year":["EPUB_METADATA"],"isbn":["EPUB_METADATA"]}});
            if attempt == 2 {
                metadata["authors"] = json!([]);
                metadata["sources"]["authors"] = json!([]);
            }
            let response=json!({"choices":[{"finish_reason":"stop","message":{"content":metadata.to_string()}}]}).to_string();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
        }
    });
    let overrides = json!({"API_ENDPOINT":endpoint,"ENABLE_ONLINE_METADATA":false,"ENABLE_MULTIMODAL":false,"PROJ_DIR":tmp.path(),"API_TIMEOUT_SECONDS":10});
    let preview = exchange(&[tool(
        1,
        "rename_books",
        json!({"path":books,"overrides":overrides}),
    )]);
    let p = content(&preview[0]);
    assert_eq!(p["success"], true, "{p}");
    assert_eq!(p["results"][0]["rename_method"], "LLM only");
    assert_eq!(p["results"][0]["renamed"], false);
    assert_eq!(p["results"][0]["would_rename"], true);
    assert_eq!(p["rename_method_counts"]["LLM only"], 1);
    assert_eq!(p["proposed_renames"], 1);
    assert_eq!(p["renamed"], 0);
    assert_eq!(p["results"][0]["conversion_method"], "none");
    assert_eq!(std::fs::read(&source).unwrap(), original);
    assert!(!books.join("Originals").exists());
    let applied = exchange(&[tool(
        2,
        "rename_books",
        json!({"path":books,"apply":true,"overrides":overrides}),
    )]);
    let a = content(&applied[0]);
    assert_eq!(a["success"], true, "{a}");
    assert_eq!(a["results"][0]["rename_method"], "LLM only");
    assert_eq!(a["results"][0]["renamed"], true);
    assert_eq!(a["rename_method_counts"]["LLM only"], 1);
    assert_eq!(a["renamed"], 1);
    assert_eq!(a["conversion_method_counts"]["none"], 1);
    assert_eq!(a["results"][0]["converted"], false);
    let dest = books.join("Rust Programming - Jane Smith (2024) [9780306406157].epub");
    assert_eq!(std::fs::read(&dest).unwrap(), original);
    assert_eq!(
        std::fs::read(books.join("Originals/unknown.epub")).unwrap(),
        original
    );
    assert!(!source.exists());
    let repeat = exchange(&[tool(
        3,
        "rename_books",
        json!({"path":books,"apply":true,"overrides":overrides}),
    )]);
    let r = content(&repeat[0]);
    assert_eq!(r["success"], true, "{r}");
    assert_eq!(r["unchanged"], 1);
    assert_eq!(r["results"][0]["existing_metadata_recovered"], true);
    assert_eq!(r["results"][0]["archived_original"], Value::Null);
    assert_eq!(
        std::fs::read_dir(books.join("Originals")).unwrap().count(),
        1
    );
    assert_eq!(std::fs::read(&dest).unwrap(), original);
    server.join().unwrap();
}
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn request(id: u32, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn exchange(requests: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rename-ebooks-mcp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for req in requests {
        writeln!(stdin, "{req}").unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn tool(id: u32, name: &str, args: Value) -> Value {
    request(id, "tools/call", json!({"name":name,"arguments":args}))
}

fn content(response: &Value) -> Value {
    assert_eq!(response["result"]["isError"], false);
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn discovery_and_session_configuration() {
    let rows = exchange(&[
        request(1, "initialize", json!({"protocolVersion":"2025-03-26"})),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        request(2, "tools/list", json!({})),
        tool(3, "get_config", json!({})),
        tool(
            4,
            "set_config",
            json!({"settings":{"MODEL":"mock-model","API_KEY":"secret-test"}}),
        ),
        tool(
            5,
            "set_config",
            json!({"settings":{"MODEL":"bad","LLM_MAX_TOKENS":99999999}}),
        ),
        tool(6, "get_config", json!({})),
        tool(7, "reset_config", json!({})),
    ]);
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(rows[1]["result"]["tools"].as_array().unwrap().len(), 5);
    assert_eq!(content(&rows[3])["API_KEY"], "[REDACTED]");
    assert_eq!(rows[4]["result"]["isError"], true);
    assert_eq!(content(&rows[5])["MODEL"], "mock-model");
    assert_eq!(content(&rows[6]), content(&rows[2]));
}

#[test]
fn inventory_excludes_archives_and_empty_preview_is_safe() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    std::fs::write(p.join("book.pdf"), b"fixture").unwrap();
    for name in ["Originals", "Failed", "empty"] {
        std::fs::create_dir(p.join(name)).unwrap();
    }
    std::fs::write(p.join("Originals/old.pdf"), b"archive").unwrap();
    std::fs::write(p.join("Failed/old.epub"), b"failure").unwrap();
    let rows = exchange(&[
        tool(1, "list_books", json!({"path":p})),
        tool(2, "rename_books", json!({"path":p.join("empty")})),
        tool(3, "list_books", json!({"path":p.join("Originals")})),
    ]);
    assert_eq!(content(&rows[0])["files"].as_array().unwrap().len(), 1);
    assert_eq!(content(&rows[1])["processed"], 0);
    assert_eq!(content(&rows[1])["apply"], false);
    assert_eq!(rows[2]["result"]["isError"], true);
    assert_eq!(std::fs::read(p.join("book.pdf")).unwrap(), b"fixture");
}
