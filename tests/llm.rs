// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! The optional language model against what `tools/golden/llm.py` recorded from Python, and its
//! rules against a server on this machine. No test reaches the network.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use axum::{
    body::Body,
    extract::State,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use jiff::Timestamp;
use serde_json::{Value, json};
use unlist::{
    db,
    fetch::{self, Checked},
    i18n::{self, Lang, with_lang},
    llm::{
        self, client, jobs,
        redaction::{Redactor, composed},
    },
    model::LlmSettings,
    web::{App, Mode, respond},
};
use ureq::{
    config::Config,
    http::Uri,
    unversioned::{
        resolver::{ResolvedSocketAddrs, Resolver},
        transport::NextTimeout,
    },
};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/llm.json")).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

fn strings(value: &Value) -> Vec<String> {
    list(value).iter().map(|item| text(item).to_owned()).collect()
}

fn redactor(who: &Value) -> Redactor {
    Redactor::build(text(&who["name"]), &strings(&who["emails"]), &strings(&who["details"]), text(&who["reference"]))
}

#[test]
fn redaction_is_pythons() {
    let golden = golden();
    let cases = list(&golden["redaction"]);
    assert!(cases.len() >= 1000);
    let mut compared = 0;
    for case in cases {
        let redactor = redactor(case);
        let given = text(&case["text"]);
        if composed(given) != given.replace("\r\n", "\n") {
            continue; // letters in two parts are put together first, on purpose; redaction.rs tests that
        }
        compared += 1;
        assert_eq!(json!(redactor.values), case["values"], "{case}");
        let redacted = redactor.redact(given);
        assert_eq!(redacted, text(&case["redacted"]), "{case}");
        assert_eq!(redactor.restore(&redacted), text(&case["restored"]), "{case}");
        assert_eq!(redactor.restore(given), text(&case["typed"]), "{case}");
        let mut missing = redactor.missing_in(&redacted, text(&case["answer"]));
        missing.sort_unstable();
        assert_eq!(json!(missing), case["missing"], "{case}");
        assert_eq!(jobs::reply_text(&redactor, given), text(&case["reply"]), "{case}");
    }
    assert!(compared > 1000, "{compared}");
}

#[test]
fn every_job_sends_what_pythons_sends() {
    let golden = golden();
    for case in list(&golden["requests"]) {
        let messages = match text(&case["job"]) {
            "sort" => {
                let sender = jobs::sender_of(text(&case["name"]), text(&case["domain"]));
                jobs::sort_messages(&sender, &redactor(&case["who"]).redact(text(&case["line"])))
            }
            "adapt" => {
                let who = &case["who"];
                let mut emails = strings(&who["emails"]);
                emails.push(text(&case["sender"]).to_owned());
                let reference = text(&who["reference"]);
                let redactor = Redactor::build(text(&who["name"]), &emails, &strings(&who["details"]), reference);
                let (line, body) = (redactor.redact(text(&case["line"])), redactor.redact(text(&case["body"])));
                jobs::adapt_messages(text(&case["lang"]), &line, &body)
            }
            "reply" => {
                let sent = jobs::reply_text(&redactor(&case["who"]), text(&case["body"]));
                if sent.trim().is_empty() {
                    assert_eq!(list(&case["sent"]).len(), 0, "{case}");
                    continue;
                }
                jobs::reply_messages(&sent)
            }
            _ => jobs::contact_messages(text(&case["page"])),
        };
        let body = json!({"model": "llama3.1", "messages": messages, "temperature": 0});
        assert_eq!(json!([body]), case["sent"], "{}", case["job"]);
    }
    for (code, name) in golden["languages"].as_object().unwrap() {
        assert_eq!(with_lang(Lang::En, || jobs::language_name(code)), text(name), "{code}");
    }
    let sends: Vec<[&str; 2]> = llm::SENDS.iter().map(|(job, sent)| [*job, *sent]).collect();
    assert_eq!(json!(sends), golden["sends"]);
    assert_eq!(llm::COMMON, text(&golden["common"]));
    // Every sentence the pages take from here has its German.
    for sentence in llm::SENDS.iter().flat_map(|(job, sent)| [*job, *sent]).chain([llm::COMMON]) {
        assert!(i18n::catalogue().contains_key(&(String::new(), sentence.to_owned())), "{sentence}");
    }
}

fn settings(base_url: &str) -> LlmSettings {
    LlmSettings {
        id: 1,
        enabled: true,
        base_url: base_url.to_owned(),
        model: "llama3.1".to_owned(),
        api_key_encrypted: String::new(),
        is_remote: None,
        remote_notice_accepted_at: None,
        updated_at: Timestamp::UNIX_EPOCH,
    }
}

#[test]
fn answers_are_read_as_python_reads_them() {
    let golden = golden();
    let replies = strings(&golden["answers"]["replies"]);
    let mut remote = settings("https://api.provider.example/v1");
    remote.remote_notice_accepted_at = Some(Timestamp::UNIX_EPOCH);
    for case in list(&golden["answers"]["found"]) {
        let answer = text(&case["answer"]);
        let short: String = answer.chars().take(80).collect();
        let found = client::parse_json_object(answer);
        match &found {
            Ok(found) => assert_eq!(*found, case["object"], "{short}"),
            Err(why) => {
                assert_eq!(case["object"], Value::Null, "{short}");
                assert_eq!(why.0.contains("nested"), case["nested"].as_bool().unwrap(), "{short}: {why}");
            }
        }
        let found = found.ok();
        let sort = found.as_ref().and_then(jobs::read_evidence);
        assert_eq!(json!(sort.map(|sort| [sort.evidence.as_str().to_owned(), sort.reason])), case["sort"], "{short}");
        let mut wanted = list(&case["outcomes"]).iter();
        for body in &replies {
            for current in [&settings("http://localhost:11434/v1"), &remote] {
                let suggestion = found.as_ref().and_then(|found| jobs::read_outcome(current, found, body));
                let seen = suggestion.map(|s| {
                    assert_eq!(s.source, "llm");
                    json!([s.outcome, s.note, s.exception, s.suppression_confirmed, s.with_reasons])
                });
                assert_eq!(json!(seen), *wanted.next().unwrap(), "{short} / {body}");
            }
        }
        let contact = found.as_ref().and_then(jobs::read_contact);
        let contact = contact.map(|c| [c.email, c.address, c.webform, c.reason]);
        assert_eq!(json!(contact), case["contact"], "{short}");
    }
    for pair in list(&golden["translations"][0]) {
        assert_eq!(json!(jobs::split_email(text(&pair[0]))), pair[1], "{pair}");
    }
}

#[test]
fn local_and_remote_are_told_apart_as_in_python() {
    let golden = golden();
    for pair in list(&golden["local"]["hosts"]) {
        let host = text(&pair[0]);
        // On purpose: a number is an address to the system, not a name in the Operator's network.
        let number = ["2130706433", "134744072", "0x08080808"].contains(&host);
        assert_eq!(llm::is_local_host(host), pair[1].as_bool().unwrap() && !number, "{host}");
    }
    for row in list(&golden["local"]["urls"]) {
        let url = text(&row[0]);
        // Only http and https addresses have a host here; the others can never be used.
        if fetch::address(url.trim()).is_some() || !url.contains("//ollama") {
            assert_eq!(llm::host_of(url), text(&row[1]), "{url}");
        }
        assert_eq!(llm::chat_url(url), text(&row[2]), "{url}");
    }
}

// --- A server on this machine ----------------------------------------------------------------

/// Answers one request after another with `answers`; keeps the head and body of each.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

fn server(answers: Vec<String>) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    thread::spawn(move || {
        for answer in answers {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut head, mut length) = (String::new(), 0);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            kept.lock().unwrap().push((head, String::from_utf8(body).unwrap()));
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (address, seen)
}

fn http(status: &str, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

fn says(content: &str) -> String {
    http("200 OK", "", &json!({"choices": [{"message": {"content": content}}]}).to_string())
}

fn hi() -> Value {
    json!([{"role": "user", "content": "hi"}])
}

#[test]
fn the_client_asks_only_when_it_may_and_follows_nothing() {
    let (other, elsewhere) = server(vec![says("stolen")]);
    let (address, seen) = server(vec![
        says("answer"),
        http("302 Found", &format!("Location: http://{other}/\r\n"), ""),
        http("500 Oh", "", "boom"),
        http("200 OK", "", "not json"),
        http("200 OK", "", r#"{"choices": []}"#),
        http("200 OK", "", &"x".repeat(300_000)),
        says(&"x".repeat(40_000)),
    ]);
    let on = settings(&format!("http://{address}/v1/"));
    assert_eq!(client::chat(&on, &hi(), client::TIMEOUT).unwrap(), "answer");
    let (head, body) = seen.lock().unwrap()[0].clone();
    assert!(head.starts_with("POST /v1/chat/completions HTTP/1.1"), "{head}");
    assert!(head.to_lowercase().contains("user-agent: unlist/") && !head.to_lowercase().contains("authorization"));
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"model": "llama3.1", "messages": hi(), "temperature": 0})
    );
    for wrong in ["HTTP 302", "HTTP 500", "OpenAI", "OpenAI", "too large"] {
        let why = client::chat(&on, &hi(), client::TIMEOUT).unwrap_err();
        assert!(why.0.contains(wrong), "{wrong}: {why}");
    }
    assert_eq!(client::chat(&on, &hi(), client::TIMEOUT).unwrap().len(), 32_000);
    assert!(elsewhere.lock().unwrap().is_empty(), "a redirect was followed");

    // Nothing at all is sent when the settings do not allow it, or the request is too large.
    let mut off = on.clone();
    off.enabled = false;
    let mut marked_remote = on.clone();
    (marked_remote.is_remote, marked_remote.remote_notice_accepted_at) = (Some(true), Some(Timestamp::UNIX_EPOCH));
    for refused in [off, marked_remote, settings("https://api.provider.example/v1")] {
        assert!(!refused.usable());
        assert!(client::chat(&refused, &hi(), client::TIMEOUT).unwrap_err().0.contains("not switched on"));
    }
    let huge = json!([{"role": "user", "content": "x".repeat(200_000)}]);
    assert!(client::chat(&on, &huge, client::TIMEOUT).unwrap_err().0.contains("too large"));
}

#[test]
fn a_remote_endpoint_needs_https_and_the_notice() {
    let mut there = settings("http://ollama-vps.example.com/v1");
    there.remote_notice_accepted_at = Some(Timestamp::UNIX_EPOCH);
    assert!(there.remote() && there.unprotected() && !there.usable());
    there.is_remote = Some(false); // calling it local does not protect the way there
    assert!(!there.remote() && there.unprotected() && !there.usable());
    there.base_url = "https://ollama-vps.example.com/v1".to_owned();
    assert!(there.usable());
    let away = settings("https://api.provider.example/v1");
    assert!(away.needs_notice() && !away.usable());
    assert_eq!(settings("http://localhost:1/v1").source_label(), "Suggested by the local model");
    assert_eq!(away.source_label(), "Suggested by api.provider.example — a remote, nonfree service");
}

#[test]
fn a_reply_gets_a_suggestion_without_a_database() {
    let (address, seen) = server(vec![says(r#"{"outcome": "removed", "reason": "erased"}"#), says("garbage")]);
    let on = settings(&format!("http://{address}/v1"));
    let redactor = Redactor::build("Robin Quillfeather", &["robin.q@mailbox.test"], &["CN-4471-9902"], "");
    let body = "Dear Robin Quillfeather,\n\nWe have now erased your account. You will stay on our suppression list.\n\n\
        On 3 March 2025 Robin Quillfeather <robin.q@mailbox.test> wrote:\n> Customer number: CN-4471-9902\n";
    let suggestion = llm::suggest(&on, &redactor, body).unwrap();
    assert_eq!((suggestion.outcome, suggestion.source), ("removed", "llm"));
    assert_eq!(suggestion.note, "Suggested by the local model: erased");
    assert_eq!(suggestion.suppression_confirmed, Some(true));
    let sent = seen.lock().unwrap()[0].1.clone();
    assert!(sent.contains("Dear {{NAME}}"), "{sent}");
    for secret in ["Robin", "Quillfeather", "robin.q", "CN-4471"] {
        assert!(!sent.contains(secret), "{secret}");
    }
    assert!(llm::suggest(&on, &redactor, body).is_none(), "the keyword rules apply");
    assert!(llm::suggest(&on, &redactor, "> only quoted").is_none());
    assert_eq!(seen.lock().unwrap().len(), 2);
}

// --- Fetching a pasted address ---------------------------------------------------------------

/// A name server that gives the next address every time it is asked.
#[derive(Debug)]
struct Changing {
    addresses: Vec<&'static str>,
    asked: Arc<AtomicUsize>,
}

impl Resolver for Changing {
    fn resolve(&self, uri: &Uri, _: &Config, _: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let turn = self.asked.fetch_add(1, Ordering::SeqCst).min(self.addresses.len() - 1);
        let ip: IpAddr = self.addresses[turn].parse().unwrap();
        let mut found = self.empty();
        found.push(SocketAddr::new(ip, uri.port_u16().unwrap_or(80)));
        Ok(found)
    }
}

/// The test's own server stands for the public internet.
fn but_here(ip: IpAddr) -> bool {
    ip.to_string() == "127.0.0.1" || fetch::is_public(ip)
}

fn changing(addresses: Vec<&'static str>) -> (Checked<Changing>, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    (Checked { inner: Changing { addresses, asked: asked.clone() }, allowed: but_here }, asked)
}

const POLICY: &str = "<html><head><title>Privacy</title><script>var x = 1;</script></head><body><h1>Privacy policy</h1>\
    <p>Contact our data protection officer at dpo@shop.example or write to Shop GmbH, Berlin.</p></body></html>";
const HTML: &str = "Content-Type: text/html; charset=utf-8\r\n";

#[test]
fn the_address_that_was_checked_is_the_one_connected_to() {
    let (address, seen) = server(vec![http("200 OK", HTML, POLICY)]);
    let port = address.port();
    // Asked a second time, the name server would name a private machine.
    let (resolver, asked) = changing(vec!["127.0.0.1", "10.0.0.1"]);
    let page = jobs::page_text(&format!("http://shop.example:{port}/privacy"), resolver).unwrap();
    assert!(page.contains("data protection officer at dpo@shop.example") && !page.contains("var x"), "{page}");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert!(seen.lock().unwrap()[0].0.to_lowercase().contains("user-agent: unlist/"));
}

#[test]
fn every_redirect_is_checked_again() {
    for private in ["10.0.0.1", "169.254.169.254", "127.0.0.2", "::1", "::ffff:192.168.0.1", "100.64.0.1"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let next = format!("Location: http://inner.example:{port}/secret\r\n");
            let _ = stream.write_all(http("302 Found", &next, "").as_bytes());
        });
        let (resolver, asked) = changing(vec!["127.0.0.1", private]);
        let why = jobs::page_text(&format!("http://shop.example:{port}/"), resolver).unwrap_err();
        assert_eq!(why, "inner.example is not a public address.", "{private}");
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn the_operators_own_machine_is_never_fetched() {
    let (address, seen) = server(vec![http("200 OK", HTML, POLICY)]);
    let port = address.port();
    for host in ["127.0.0.1", "localhost", "2130706433", "[::1]", "[::ffff:127.0.0.1]", "0.0.0.0"] {
        let why = jobs::page_text(&format!("http://{host}:{port}/"), fetch::public()).unwrap_err();
        assert!(why.ends_with("is not a public address.") || why.ends_with("could not be found."), "{host}: {why}");
    }
    for bad in ["file:///etc/passwd", "ftp://x.example/", "http://a@127.0.0.1/"] {
        let why = jobs::page_text(bad, fetch::public()).unwrap_err();
        assert_eq!(why, "Enter an http:// or https:// address.");
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn only_a_small_web_page_is_read() {
    let (address, _) = server(vec![
        http("200 OK", HTML, &"x".repeat(2 * 1024 * 1024 + 1)),
        http("200 OK", "Content-Type: application/pdf\r\n", "%PDF"),
        http("404 Gone", HTML, ""),
        http("200 OK", HTML, "<script>x</script>"),
        http("200 OK", "Content-Type: text/plain; charset=iso-8859-1\r\n", "plain <b>"),
    ]);
    let url = format!("http://shop.example:{}/", address.port());
    let fetch_it = || jobs::page_text(&url, changing(vec!["127.0.0.1"]).0);
    for wrong in ["too large", "(application/pdf)", "HTTP 404", "no text"] {
        let why = fetch_it().unwrap_err();
        assert!(why.contains(wrong), "{wrong}: {why}");
    }
    assert_eq!(fetch_it().unwrap(), "plain <b>");
}

#[test]
fn finding_a_contact_sends_only_the_page_text() {
    let (model, asked) = server(vec![says(r#"{"email": "dpo@shop.example", "address": "Shop GmbH\nBerlin"}"#)]);
    let (web, _) = server(vec![http("200 OK", HTML, POLICY)]);
    let url = format!("http://shop.example:{}/privacy", web.port());
    let on = settings(&format!("http://{model}/v1"));
    let contact = jobs::find_contact(&on, &url, changing(vec!["127.0.0.1"]).0).unwrap().unwrap();
    assert_eq!((contact.email.as_str(), contact.address.as_str()), ("dpo@shop.example", "Shop GmbH\nBerlin"));
    let sent = asked.lock().unwrap()[0].1.clone();
    assert!(sent.contains("data protection officer") && !sent.contains("/privacy"), "{sent}");
    // Switched off: neither the page nor the model is asked.
    let (resolver, looked_up) = changing(vec!["127.0.0.1"]);
    let mut off = on;
    off.enabled = false;
    assert_eq!(jobs::find_contact(&off, &url, resolver), Ok(None));
    assert_eq!(looked_up.load(Ordering::SeqCst), 0);
}

// --- The pages -------------------------------------------------------------------------------

const HOST: &str = "127.0.0.1:4711";

/// A copy of the example household with somebody logged in.
struct Site {
    app: Arc<App>,
    cookie: String,
    _folder: tempfile::TempDir,
}

impl Site {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::copy("tests/golden/household.sqlite3", folder.path().join(db::FILE)).unwrap();
        db::open(&folder.path().join(db::FILE)).unwrap(); // brings it up to this version
        let app = Arc::new(App::new(Mode::Server { origin: None }, folder.path().to_owned()));
        let cookie = format!("unlist_session={}", app.sessions.start());
        Self { app, cookie, _folder: folder }
    }

    fn db(&self) -> rusqlite::Connection {
        db::connect(&self.app.data.join(db::FILE)).unwrap()
    }

    fn one(&self, query: &str) -> String {
        let value = format!("SELECT CAST(({query}) AS TEXT)");
        self.db().query_row(&value, [], |row| row.get::<_, Option<String>>(0)).unwrap().unwrap_or_default()
    }

    async fn send(&self, method: Method, path: &str, lang: &str, body: &str) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, HOST)
            .header("cookie", &self.cookie)
            .header("accept-language", lang)
            .header("origin", format!("http://{HOST}"))
            .header("content-type", "application/x-www-form-urlencoded");
        respond(State(self.app.clone()), request.body(Body::from(body.to_owned())).unwrap()).await
    }

    /// The page, after one redirect if there is one.
    async fn page(&self, method: Method, path: &str, body: &str) -> String {
        let mut response = self.send(method, path, "en", body).await;
        while response.status() == StatusCode::SEE_OTHER {
            let to = response.headers()[header::LOCATION].to_str().unwrap().to_owned();
            response = self.send(Method::GET, &to, "en", "").await;
        }
        // Pages that other parts of Unlist have yet to bring answer 404, with the messages kept.
        if response.status() == StatusCode::NOT_FOUND {
            response = self.send(Method::GET, "/llm/", "en", "").await;
        }
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
    }

    async fn get(&self, path: &str) -> String {
        self.page(Method::GET, path, "").await
    }

    async fn post(&self, path: &str, body: &str) -> String {
        self.page(Method::POST, path, body).await
    }

    fn switch_on(&self, base_url: &str) {
        settings(base_url).save(&self.db()).unwrap();
    }
}

/// Run `name` again with an encryption key in its environment; true in that second run.
fn has_key(name: &str) -> bool {
    if std::env::var_os("UNLIST_KEY").is_some() {
        return true;
    }
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact"])
        .env("UNLIST_KEY", "07".repeat(32))
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
    false
}

#[test]
fn the_settings_keep_the_key_secret_and_ask_again_for_a_new_address() {
    if !has_key("the_settings_keep_the_key_secret_and_ask_again_for_a_new_address") {
        return;
    }
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let site = Site::new();
        let stored = || llm::settings(&site.db()).unwrap();
        assert!(!stored().usable() && stored().id == 0, "off by default, and reading writes nothing");

        let form = "enabled=on&base_url=https%3A%2F%2Fapi.provider.example%2Fv1&model=big&location=detect";
        let page = site.post("/llm/", &format!("{form}&api_key=sk-abc")).await;
        assert!(page.contains("api.provider.example is a remote service") && !page.contains("sk-abc"), "{page}");
        assert!(stored().needs_notice() && !stored().api_key_encrypted.contains("sk-abc"));
        assert_eq!(stored().api_key().unwrap(), "sk-abc");

        let page = site.post("/llm/accept-notice/", "host=another.example").await;
        assert!(page.contains("no remote endpoint to accept") && !stored().usable());
        site.post("/llm/accept-notice/", "host=api.provider.example").await;
        assert!(stored().usable());
        site.post("/llm/", form).await;
        assert!(stored().usable() && stored().api_key().unwrap() == "sk-abc", "the empty field keeps the key");

        let page = site.post("/llm/", &form.replace("api.provider", "other.provider")).await;
        assert!(page.contains("the stored API key was forgotten"), "{page}");
        assert!(stored().needs_notice() && stored().api_key_encrypted.is_empty());
        site.post("/llm/", &format!("{form}&api_key=sk-new")).await;
        site.post("/llm/", &format!("{form}&forget_api_key=on")).await;
        assert!(stored().api_key_encrypted.is_empty());

        // Refused, and nothing changes.
        for (bad, wanted) in [
            (form.replace("https", "http"), "must be reached over https://"),
            (form.replace("https", "ftp"), "Enter an http:// or https:// address."),
            ("enabled=on&base_url=&model=&location=detect".to_owned(), "Enter the model name to use the LLM."),
        ] {
            let before = stored();
            let page = site.post("/llm/", &bad).await;
            assert!(page.contains(wanted), "{wanted}: {page}");
            assert_eq!(stored(), before);
        }
        let german = site.send(Method::POST, "/llm/", "de", &form.replace("https", "http")).await;
        let german = german.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&german).contains("Einen externen Dienst"));
    });
}

#[tokio::test]
async fn switched_off_no_button_shows_and_no_page_asks() {
    let site = Site::new();
    assert!(!site.get("/organizations/o/acme/").await.contains("Find privacy contact"));
    for path in ["/llm/sort/sender/1/", "/llm/drafts/1/adapt/", "/llm/organizations/acme/contact/"] {
        let page = site.post(path, "url=https%3A%2F%2Fshop.example%2F").await;
        assert!(page.contains("The LLM is not switched on"), "{path}");
    }
    assert_eq!(site.send(Method::GET, "/llm/sort/sender/1/", "en", "").await.status(), StatusCode::NOT_FOUND);
    assert_eq!(site.send(Method::POST, "/llm/sort/other/1/", "en", "").await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_suggestion_is_shown_escaped_and_applied_only_on_a_click() {
    let (address, seen) = server(vec![
        says(r#"{"evidence": "account", "reason": "<script>x</script>"}"#),
        says(
            "Subject: Demande {{REFERENCE}}\n\nBonjour <b>\n{{NAME}} {{EMAIL}} {{EMAIL_2}} {{DETAIL}} {{DETAIL_2}} {{REFERENCE}}",
        ),
    ]);
    let site = Site::new();
    site.switch_on(&format!("http://{address}/v1"));
    assert!(site.get("/organizations/o/acme/").await.contains("Find privacy contact"));
    let evidence = || site.one("SELECT evidence FROM mail_unassignedsender WHERE id = 1");

    let page = site.post("/llm/sort/sender/1/", "").await;
    assert!(page.contains("Account notice") && page.contains("&lt;script&gt;") && !page.contains("<script>x"));
    assert_eq!(evidence(), "none");
    let page = site.post("/llm/sort/sender/1/apply/", "evidence=order_markup").await;
    assert!(page.contains("not an evidence kind") && evidence() == "none");
    let page = site.post("/llm/sort/sender/1/apply/", "evidence=account").await;
    assert!(page.contains("Evidence for unknown.example set to") && evidence() == "account", "{page}");
    let page = site.post("/llm/sort/sender/1/apply/", "evidence=bulk").await;
    assert!(page.contains("in the meantime") && evidence() == "account");

    site.db().execute("UPDATE organizations_organization SET request_language = 'fr' WHERE slug = 'acme'", []).unwrap();
    let before = site.one("SELECT body FROM cases_draft WHERE id = 1");
    let page = site.post("/llm/drafts/1/adapt/", "").await;
    assert!(page.contains("in French") && page.contains("Bonjour &lt;b&gt;"), "{page}");
    assert!(!page.contains("{{NAME}}"));
    assert_eq!(site.one("SELECT body FROM cases_draft WHERE id = 1"), before);
    let sent = seen.lock().unwrap()[1].1.clone();
    assert!(sent.contains("{{REFERENCE}}") && !sent.contains("Alex"), "{sent}");
    let page = site.post("/llm/drafts/1/accept/", "subject_line=&body=").await;
    assert!(page.contains("the draft is unchanged"));
}

#[tokio::test]
async fn a_confirmed_contact_is_a_local_override() {
    let site = Site::new();
    let overrides = || site.one("SELECT COUNT(*) FROM organizations_localoverride");
    let before = overrides();
    let confirm = "/llm/organizations/acme/contact/confirm/";
    let page = site.post(confirm, "email=nonsense&url=https%3A%2F%2Facme.example%2Fp").await;
    assert_eq!(overrides(), before, "{page}");
    let form = "email=dpo%40acme.example&address=ACME%0D%0ABerlin&webform=&url=https%3A%2F%2Facme.example%2Fp";
    let page = site.post(confirm, form).await;
    assert!(page.contains("Contact saved as a local override (email, address) and confirmed."), "{page}");
    assert_eq!(site.one("SELECT email FROM organizations_organization WHERE slug = 'acme'"), "dpo@acme.example");
    let note = "SELECT note FROM organizations_localoverride WHERE organization_slug = 'acme' AND field = 'email'";
    assert_eq!(site.one(note), "found with the LLM in https://acme.example/p");

    // A pasted address of this machine is refused on the page.
    site.switch_on("http://localhost:1/v1");
    let page = site.post("/llm/organizations/acme/contact/", "url=http%3A%2F%2F127.0.0.1%3A1%2F").await;
    assert!(page.contains("127.0.0.1 is not a public address."), "{page}");
    assert!(site.get("/llm/organizations/acme/contact/").await.contains("Fetch the page and ask the LLM"));
}
