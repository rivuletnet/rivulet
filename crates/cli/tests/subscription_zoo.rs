//! What providers answer with, from the address a person pastes to a
//! connection through one of the nodes. Every sample is made up.
use rivulet_cli::registry;
use rivulet_config::import::{Input, Preview, Status};
use rivulet_control::{Handler, methods::Request};
use rivulet_engine::{Engine, EngineOptions};
use serde_json::{Value, json};
use std::{fmt::Write as _, io::Write as _, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

/// The node of a sample that is really there.
const REAL: &str = "能连";

/// What the provider answers a request with, by the request's head.
type Answer = Arc<dyn Fn(&str) -> Vec<u8> + Send + Sync>;

async fn head(stream: &mut BufReader<TcpStream>) -> String {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        if stream.read_line(&mut head).await.unwrap_or(0) == 0 {
            break;
        }
    }
    head
}

/// A provider, by its address with a token in it.
async fn provider(answer: Answer) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/sub?token=fixture",
        listener.local_addr().unwrap()
    );
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let response = answer(&head(&mut stream).await);
                let _ = stream.write_all(&response).await;
            });
        }
    });
    url
}

/// An HTTP proxy that is every destination itself, sending back what it gets.
async fn proxy() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                head(&mut stream).await;
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
                let mut buffer = [0; 1024];
                while let Ok(n) = stream.read(&mut buffer).await
                    && n > 0
                {
                    let _ = stream.write_all(&buffer[..n]).await;
                }
            });
        }
    });
    port
}

fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut all = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    all.extend_from_slice(body);
    all
}

/// The Chinese words for a reason, as every client fills them in: a part
/// without its value is left out.
fn words(code: &str, params: &Value) -> String {
    let table = std::fs::read_to_string(here("../../apps/text.toml")).unwrap();
    let key = format!("\"{code}\" = {{ zh = \"");
    let Some(line) = table.lines().find_map(|l| l.strip_prefix(&key)) else {
        panic!("{code} has no words");
    };
    let phrase = line.split_once("\", en = ").unwrap().0;
    let parts = phrase.split(" · ").filter_map(|part| {
        let mut part = part.to_owned();
        let known = params.as_object().into_iter().flatten();
        for (name, value) in known.filter(|(_, value)| !value.is_null()) {
            let value = value.as_str().map_or(value.to_string(), str::to_owned);
            part = part.replace(&format!("{{{name}}}"), &value);
        }
        (!part.contains('{')).then_some(part)
    });
    parts.collect::<Vec<_>>().join(" · ")
}

/// What came through, and everything that did not come through as it was.
fn summary(preview: &Preview) -> String {
    let f = &preview.fragment;
    let mut out = format!("{:?}", preview.format);
    for (what, count) in [
        ("nodes", f.nodes.len()),
        ("groups", f.groups.len()),
        ("subscriptions", f.subscriptions.len()),
        ("rules", f.rules.len()),
        ("rule sets", f.rule_sets.len()),
    ] {
        if count > 0 {
            write!(out, " · {count} {what}").unwrap();
        }
    }
    out.push('\n');
    let items = &preview.report.items;
    for item in items.iter().filter(|i| i.status != Status::Converted) {
        // Most of what is read is written anew; of these it matters how.
        if item.status == Status::Rewritten && !matches!(&*item.kind, "group" | "setting") {
            continue;
        }
        let status = format!("{:?}", item.status).to_lowercase();
        let called = item.name.as_ref().unwrap_or(&item.location);
        write!(out, "  {status} {} {called}", item.kind).unwrap();
        if item.status != Status::Local {
            let why = item.details.as_ref().map_or(item.reason.clone(), |d| {
                words(&code(&d.code), &json!(d.params))
            });
            write!(out, "：{why}").unwrap();
        }
        out.push('\n');
    }
    assert!(
        preview.report.geo_rules.is_empty(),
        "nothing left to choose"
    );
    out
}

fn code(code: impl serde::Serialize) -> String {
    json!(code).as_str().unwrap().to_owned()
}

/// Reads `input` as a first use does and connects, saying how that went.
async fn paste(input: Input) -> String {
    let url = match &input {
        Input::Url { url, .. } => Some(url.clone()),
        Input::Text { .. } => None,
    };
    let (first, _) = match rivulet_engine::first_profile(input, registry()).await {
        Ok(first) => first,
        Err(e) => {
            let rpc = e.to_rpc();
            let reason = rpc.reason_code.expect("a failure has a reason of its own");
            let detail = &rpc.data.as_ref().unwrap_or(&Value::Null)["diagnostics"][0];
            let said = match detail["code"].as_str() {
                Some(own) => words(own, &detail["params"]),
                None => words(&code(reason), &json!(rpc.params)),
            };
            return format!("refused：{said}\n");
        }
    };
    let name = first.name.as_ref().map(|name| format!("named {name}\n"));
    let profile = match url {
        Some(url) => json!({"url": url, "select": true}),
        // Rule sets are there for the asking, and nobody answers.
        None => json!({
            "name": "pasted",
            "select": true,
            "config": first.config_text.replace("https://raw.githubusercontent.com", NOWHERE),
        }),
    };
    let connects = match connect(profile).await {
        Ok(()) => "connects\n".to_owned(),
        Err(e) => format!("does not connect: {e}\n"),
    };
    summary(&first.preview) + &name.unwrap_or_default() + &connects
}

/// Nothing listens there.
const NOWHERE: &str = "http://127.0.0.1:9";

fn fixture(name: &str) -> PathBuf {
    here("tests/fixtures/zoo").join(name)
}

fn here(path: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo")).join(path)
}

fn sample(name: &str, proxy: u16) -> String {
    std::fs::read_to_string(fixture(name))
        .unwrap()
        .replace("@PROXY@", &proxy.to_string())
        .replace("@HERE@", NOWHERE)
}

/// Compares with what `name` records. `RIVULET_BLESS=1` records it anew.
fn expect(name: &str, sections: &[(String, String)]) {
    let got: String = sections
        .iter()
        .map(|(title, body)| format!("# {title}\n{body}\n"))
        .collect();
    if std::env::var_os("RIVULET_BLESS").is_some() {
        std::fs::write(fixture(name), got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(fixture(name)).unwrap_or_default();
    let changed = got.lines().zip(want.lines().chain(std::iter::repeat("")));
    let changed = changed.enumerate().find(|(_, (got, want))| got != want);
    assert!(got == want, "{name} differs, first at {changed:?}\n{got}");
}

/// Makes `profile` the one in use and goes on to a connection through [`REAL`].
async fn connect(profile: Value) -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    std::fs::create_dir_all(&options.state_dir).unwrap();
    std::fs::write(
        options.state_dir.join("device.jsonc"),
        json!({"inbounds":[{"type":"mixed","name":"in","listen":"127.0.0.1","listen_port":0}]})
            .to_string(),
    )
    .unwrap();
    let file = dir.path().join("config.jsonc");
    std::fs::write(&file, r#"{"final":"direct"}"#).unwrap();
    options.config_file = Some(file);
    options.rule_set_startup_wait = Duration::from_millis(200);
    let engine = Engine::start(registry(), options, r#"{"final":"direct"}"#)
        .await
        .unwrap();
    let ask = async |method: &str, params: Value| {
        let request = Request::parse(method, params).unwrap();
        engine
            .handle(request)
            .await
            .map(|reply| reply.encode(method).unwrap())
            .map_err(|e| format!("{method}: {:?} {}", e.reason_code, e.message))
    };
    ask("profile.create", profile).await?;
    let state = ask("state.get", json!({})).await?;
    let mut state: rivulet_control::types::RuntimeState = serde_json::from_value(state).unwrap();
    state.expand();
    for (group, status) in &state.groups {
        let real = status
            .members
            .iter()
            .find(|m| m.rsplit('/').next() == Some(REAL));
        if let Some(real) = real {
            let _ = ask("selector.select", json!({"group": group, "member": real})).await;
        }
    }
    let info = ask("daemon.info", json!({})).await?;
    let port = info["listeners"][0]["addresses"][0].as_str().unwrap();
    let mut stream = BufReader::new(TcpStream::connect(port).await.unwrap());
    stream
        .write_all(b"CONNECT site.example:443 HTTP/1.1\r\nHost: site.example:443\r\n\r\n")
        .await
        .unwrap();
    let status = head(&mut stream).await;
    if !status.starts_with("HTTP/1.1 200") {
        return Err(format!("connect: {}", status.lines().next().unwrap_or("")));
    }
    stream.write_all(b"ping").await.unwrap();
    let mut back = [0; 4];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut back))
        .await
        .map_err(|_| "no echo")?
        .map_err(|e| format!("echo: {e}"))?;
    Ok(())
}

/// What providers send, in each format.
#[tokio::test]
async fn formats() {
    let port = proxy().await;
    let mut results = Vec::new();
    for name in [
        "clash.yaml",
        "nodes.yaml",
        "sing-box-new.json",
        "sing-box-old.json",
        "links.txt",
        "sip008.json",
        "surge.conf",
        "expired.yaml",
    ] {
        let text = sample(name, port);
        results.push((name.to_owned(), paste(Input::Text { text }).await));
    }
    expect("formats.txt", &results);
}

fn base64(text: &str) -> String {
    use base64ct::{Base64, Encoding};
    Base64::encode_string(text.as_bytes())
}

fn gzip(text: &str) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    encoder.write_all(text.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

/// The ways a server answers, from what works to what cannot.
#[tokio::test]
async fn answers() {
    let port = proxy().await;
    let read = |name| sample(name, port);
    let nodes = &read("nodes.yaml");
    let links = &read("links.txt");
    let more = |line: &str| format!("{nodes}  - {line}\n");
    let ok = |body: &[u8]| response("200 OK", "", body);
    let status = |status| response(status, "", b"");
    let half = |text: &str| text[..text.floor_char_boundary(text.len() / 2)].to_owned();
    let with_status = format!(
        "STATUS=剩余流量：88 GB\r\nREMARKS=Example\r\n{}",
        links.replace('\n', "\r\n")
    );
    let headers = "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename*=UTF-8''%E4%BE%8B%E5%AD%90\r\nProfile-Update-Interval: 24\r\nSubscription-Userinfo: upload=1; download=2; total=3.5E10; expire=\r\n";
    let mut cut = ok(nodes.as_bytes());
    cut.truncate(cut.len() - 80);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("nodes, with headers", response("200 OK", headers, nodes.as_bytes())),
        ("nodes, after a byte order mark", ok(format!("\u{feff}{nodes}").as_bytes())),
        ("nodes, gzip", response("200 OK", "Content-Encoding: gzip\r\n", &gzip(nodes))),
        ("links, base64 as text/html", response("200 OK", "Content-Type: text/html\r\n", base64(links).as_bytes())),
        ("links, base64 with status lines", ok(base64(&with_status).as_bytes())),
        ("links, plain with status lines", ok(with_status.as_bytes())),
        ("links, after a byte order mark", ok(format!("\u{feff}{links}").as_bytes())),
        ("a node with a wrong port and one that is none", ok(more("{name: bad, type: ss, server: x.example, port: '99999', cipher: aes-256-gcm, password: x}\n  - not-a-node").as_bytes())),
        ("a port and a password of the other type", ok(more("{name: 007, type: ss, server: x.example, port: '8388', cipher: aes-256-gcm, password: 12345678}").as_bytes())),
        ("nothing", ok(b"")),
        ("204", b"HTTP/1.1 204 No Content\r\n\r\n".to_vec()),
        ("401", status("401 Unauthorized")),
        ("403", status("403 Forbidden")),
        ("404", status("404 Not Found")),
        ("429", status("429 Too Many Requests")),
        ("502", status("502 Bad Gateway")),
        ("a login page", ok(read("login.html").as_bytes())),
        ("a challenge page", response("403 Forbidden", "", read("challenge.html").as_bytes())),
        ("an error in JSON", ok(br#"{"status":"fail","message":"token is error"}"#)),
        ("an error in words", ok(b"token is error")),
        ("only nodes of another kind", ok(b"proxies:\n  - {name: a, type: ssr, server: a.example, port: 1}\n")),
        ("only such nodes, with rules", ok(b"proxies:\n  - {name: a, type: ssr, server: a.example, port: 1}\nproxy-groups: [{name: g, type: select, proxies: [a]}]\nrules: ['MATCH,g']\n")),
        ("no nodes", ok(b"proxies:\nproxy-groups:\nrules:\n")),
        ("cut off by the network", cut),
        ("cut off, YAML", ok(&nodes.as_bytes()[..nodes.len() - 40])),
        ("cut off, JSON", ok(half(&read("sing-box-new.json")).as_bytes())),
        ("cut off, gzip", response("200 OK", "Content-Encoding: gzip\r\n", &gzip(nodes)[..60])),
        ("a tab in YAML", ok(b"proxies:\n\t- {name: a, type: http, server: a.example, port: 80}\n")),
        ("GBK", ok(b"proxies:\n  - {name: \xcf\xe3\xb8\xdb, type: http, server: a.example, port: 80}\n")),
    ];
    let mut results = Vec::new();
    for (name, bytes) in cases {
        let url = provider(Arc::new(move |_| bytes.clone())).await;
        results.push((name.to_owned(), paste(address(url)).await));
    }
    // Something listens, and does not speak TLS.
    let url = provider(Arc::new(|_| b"nonsense".to_vec())).await;
    let url = url.replace("http:", "https:");
    results.push((
        "no TLS where it is expected".to_owned(),
        paste(address(url)).await,
    ));
    let url = format!("{NOWHERE}/sub");
    results.push(("nobody there".to_owned(), paste(address(url)).await));
    let body = nodes.clone();
    let moved = provider(Arc::new(move |head| {
        if head.starts_with("GET /sub") {
            response("302 Found", "Location: /next?token=fixture\r\n", b"")
        } else {
            response("200 OK", "", body.as_bytes())
        }
    }));
    results.push(("elsewhere".to_owned(), paste(address(moved.await)).await));
    // Clash for those that say they read it, and links for all others.
    let (rules, links) = (read("clash.yaml"), links.clone());
    let by_client = provider(Arc::new(move |head| {
        let agent = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("user-agent").then_some(value)
        });
        let body = match agent {
            Some(agent) if agent.contains("mihomo") => &rules,
            _ => &links,
        };
        response("200 OK", "", body.as_bytes())
    }));
    let url = by_client.await;
    results.push(("by client".to_owned(), paste(address(url.clone())).await));
    let other = Input::Url {
        url,
        user_agent: Some("v2rayN/7".to_owned()),
    };
    results.push(("by client, as another one".to_owned(), paste(other).await));
    expect("answers.txt", &results);
}

fn address(url: String) -> Input {
    Input::Url {
        url,
        user_agent: None,
    }
}

/// Neither thousands of nodes nor megabytes of rules are too much.
#[tokio::test]
async fn large() {
    let mut body = sample("nodes.yaml", proxy().await);
    for i in 0..3000 {
        writeln!(body, "  - {{name: \"节点 {i:04}\", type: ss, server: n{i}.node.example, port: 8388, cipher: aes-256-gcm, password: fixture-{i}}}").unwrap();
    }
    body += "rules:\n";
    for i in 0..100_000 {
        writeln!(body, "  - DOMAIN-SUFFIX,site{i}.example,DIRECT").unwrap();
    }
    body += "  - MATCH,能连\n";
    let url = provider(Arc::new(move |_| response("200 OK", "", body.as_bytes()))).await;
    let result = paste(address(url)).await;
    assert!(result.contains("3003 nodes"), "{result}");
    assert!(result.ends_with("connects\n"), "{result}");
}
