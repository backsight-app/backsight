//! Each kind of service against a fake one on this PC: good, broken JSON, thinking text, wrong key,
//! too many requests, slow, huge; plus the address check and model lists.

use super::*;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// One scripted answer: status, extra header lines, body, and a wait before answering.
struct Reply {
    status: u16,
    headers: &'static str,
    body: String,
    wait: Duration,
}

fn reply(status: u16, body: impl Into<String>) -> Reply {
    Reply { status, headers: "", body: body.into(), wait: Duration::ZERO }
}

/// A fake service answering `replies` in turn; returns its address and every request it got.
fn serve(replies: Vec<Reply>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for r in replies {
            let Ok((mut s, _)) = listener.accept() else { return };
            let mut reader = BufReader::new(s.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            let _ = std::io::Read::read_exact(&mut reader, &mut body);
            log.lock().unwrap().push(format!("{head}\r\n{}", String::from_utf8_lossy(&body)));
            std::thread::sleep(r.wait);
            let _ = write!(
                s,
                "HTTP/1.1 {} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{}\r\n{}",
                r.status,
                r.body.len(),
                r.headers,
                r.body
            );
        }
    });
    (address, seen)
}

const PICKS: &str = r#"{"picks":[{"start_s":40,"end_s":70,"score":91,"title":"1v3 clutch","description":"Alone on B.","why":"You calmly clutch a 1v3"}]}"#;

/// `text` as `kind`'s answer body.
fn wrapped(kind: Kind, text: &str) -> String {
    match kind {
        Kind::Openai => serde_json::json!({ "choices": [{ "message": { "content": text }, "finish_reason": "stop" }] }),
        Kind::Ollama => serde_json::json!({ "message": { "content": text }, "done": true }),
        Kind::Messages => {
            serde_json::json!({ "content": [{ "type": "text", "text": text }], "stop_reason": "end_turn" })
        }
    }
    .to_string()
}

fn kinds() -> [Provider; 3] {
    [provider("openai").unwrap(), provider("ollama").unwrap(), provider("anthropic").unwrap()]
}

fn helper(p: &Provider, address: &str, timeout: Duration) -> Service {
    let base = check_address(address).unwrap();
    connect_with(p, "test-model", base, Some("sk-test-123".into()), timeout, LONGEST_WAIT).unwrap()
}

fn ask_with(p: &Provider, replies: Vec<Reply>) -> (Result<Vec<Pick>, Error>, Vec<String>) {
    let (address, seen) = serve(replies);
    let got = helper(p, &address, Duration::from_secs(5)).pick(&request::sample());
    let seen = seen.lock().unwrap().clone();
    (got, seen)
}

#[test]
fn a_good_answer_gives_picks_and_the_request_is_clean() {
    for p in kinds() {
        let (got, seen) = ask_with(&p, vec![reply(200, wrapped(p.kind, PICKS))]);
        let got = got.unwrap_or_else(|e| panic!("{}: {e}", p.id));
        assert_eq!((got.len(), got[0].title.as_str(), got[0].score), (1, "1v3 clutch", 91), "{}", p.id);
        let req = &seen[0];
        assert!(!req.contains("temperature") && !req.to_lowercase().contains("c:\\"), "{}: {req}", p.id);
        assert!(!req.lines().next().unwrap().contains("sk-test"), "{}: the key is never in the address", p.id);
        let header =
            if p.kind == Kind::Messages { "x-api-key: sk-test-123" } else { "authorization: Bearer sk-test-123" };
        assert!(req.to_lowercase().contains(&header.to_lowercase()), "{}: {req}", p.id);
        let path = match p.kind {
            Kind::Openai => "POST /chat/completions ",
            Kind::Ollama => "POST /api/chat ",
            Kind::Messages => "POST /messages ",
        };
        assert!(req.starts_with(path), "{}: {req}", p.id);
        if p.kind == Kind::Messages {
            assert!(req.contains("anthropic-version: 2026-10-21"), "{req}");
        }
    }
}

#[test]
fn thinking_text_is_removed() {
    for p in kinds() {
        let text = format!("<think>The user wants {{\"picks\": []}}, let me think.</think>\n{PICKS}");
        let (got, _) = ask_with(&p, vec![reply(200, wrapped(p.kind, &text))]);
        assert_eq!(got.unwrap().len(), 1, "{}", p.id);
    }
}

#[test]
fn broken_json_is_asked_once_more_then_given_up() {
    for p in kinds() {
        let (got, seen) =
            ask_with(&p, vec![reply(200, wrapped(p.kind, "{\"picks\": [")), reply(200, wrapped(p.kind, PICKS))]);
        assert_eq!((got.unwrap().len(), seen.len()), (1, 2), "{}: the retry worked", p.id);
        if p.kind == Kind::Openai {
            let cut = serde_json::json!({ "choices": [{ "message": { "content": "{\"picks\": [" }, "finish_reason": "length" }] });
            let (got, seen) = ask_with(&p, vec![reply(200, cut.to_string()), reply(200, wrapped(p.kind, PICKS))]);
            assert_eq!((got.unwrap().len(), seen.len()), (1, 2), "a cut-off answer is asked once more");
        }
        let (got, seen) =
            ask_with(&p, vec![reply(200, wrapped(p.kind, "nope")), reply(200, "not even json"), reply(200, PICKS)]);
        assert_eq!((got, seen.len()), (Err(Error::BadAnswer), 2), "{}: only one retry", p.id);
    }
}

#[test]
fn a_wrong_key_says_so() {
    for p in kinds() {
        let (got, seen) = ask_with(&p, vec![reply(401, r#"{"error":"bad key"}"#)]);
        assert_eq!((got, seen.len()), (Err(Error::WrongKey), 1), "{}", p.id);
    }
}

#[test]
fn too_many_requests_waits_once() {
    for p in kinds() {
        let busy = || Reply { headers: "retry-after: 0\r\n", ..reply(429, "{}") };
        let (got, seen) = ask_with(&p, vec![busy(), reply(200, wrapped(p.kind, PICKS))]);
        assert_eq!((got.map(|g| g.len()), seen.len()), (Ok(1), 2), "{}", p.id);
        let (got, seen) = ask_with(&p, vec![busy(), busy(), busy()]);
        assert_eq!((got, seen.len()), (Err(Error::Busy), 2), "{}", p.id);
    }
    assert_eq!(retry_after(Some("3")), Duration::from_secs(3));
    assert_eq!(retry_after(Some("86400")), LONGEST_WAIT);
    assert_eq!(retry_after(Some("Fri, 31 Dec 1999 23:59:59 GMT")), Duration::from_secs(10));
}

#[test]
fn a_slow_service_times_out() {
    for p in kinds() {
        let slow = || Reply { wait: Duration::from_secs(3), ..reply(200, wrapped(p.kind, PICKS)) };
        let (address, _) = serve(vec![slow(), slow()]);
        let mut asked = Vec::new();
        let started = Instant::now();
        let got = helper(&p, &address, Duration::from_millis(500))
            .pick_some_live(&request::sample(), &mut |_, _, h| {
                asked.extend(matches!(h, Heard::Asking { .. }).then_some(h))
            });
        assert_eq!(
            (got, asked),
            (Err(Error::Slow), vec![Heard::Asking { retry: false }, Heard::Asking { retry: true }]),
            "{}: asked once more, then given up",
            p.id
        );
        assert!(started.elapsed() < Duration::from_secs(3), "{}", p.id);
    }
}

#[test]
fn a_huge_answer_is_refused() {
    for p in kinds() {
        let (got, _) = ask_with(&p, vec![reply(200, "x".repeat(answer::MOST_BYTES + 10))]);
        assert_eq!(got, Err(Error::TooBig), "{}", p.id);
    }
}

#[test]
fn nothing_listening_is_not_running_or_unreachable() {
    let address = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    let got = helper(&kinds()[1], &address, Duration::from_secs(5)).pick(&request::sample());
    assert_eq!(got, Err(Error::NotRunning), "a helper on this PC that isn't running says so");
    // The same for an online service is "can't reach it", never "start the program".
    let mut online = helper(&kinds()[0], &address, Duration::from_secs(5));
    online.local = false;
    assert_eq!(online.pick(&request::sample()), Err(Error::Unreachable));
    assert!(Error::Unreachable.to_string().contains("internet") && !Error::NotRunning.to_string().contains("internet"));
}

/// The error each service sends, mapped to what Backsight says (from each one's docs, see
/// platform-notes.md).
#[test]
fn each_refusal_says_exactly_why() {
    let cases: &[(u16, &str, Error)] = &[
        // OpenAI
        (
            401,
            r#"{"error":{"message":"Incorrect API key provided","type":"invalid_request_error","code":"invalid_api_key"}}"#,
            Error::WrongKey,
        ),
        (
            429,
            r#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota","code":"insufficient_quota"}}"#,
            Error::NoCredit,
        ),
        (
            429,
            r#"{"error":{"message":"Rate limit reached for requests","type":"requests","code":"rate_limit_exceeded"}}"#,
            Error::Busy,
        ),
        (
            503,
            r#"{"error":{"message":"overloaded","type":"service_unavailable_error","code":"server_is_overloaded"}}"#,
            Error::Down,
        ),
        // The Messages API
        (
            400,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the API."}}"#,
            Error::NoCredit,
        ),
        (402, r#"{"type":"error","error":{"type":"billing_error","message":"Billing issue"}}"#, Error::NoCredit),
        (
            401,
            r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
            Error::WrongKey,
        ),
        (529, r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#, Error::Down),
        // Gemini
        (
            400,
            r#"[{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT"}}]"#,
            Error::WrongKey,
        ),
        (
            401,
            r#"{"error":{"code":"authentication","message":"The API key is missing, invalid, or expired."}}"#,
            Error::WrongKey,
        ),
        (
            429,
            r#"{"error":{"code":429,"message":"Resource has been exhausted (e.g. check quota).","status":"RESOURCE_EXHAUSTED"}}"#,
            Error::Busy,
        ),
        (
            403,
            r#"{"error":{"code":403,"message":"Your API key was reported as leaked. Please use another API key.","status":"PERMISSION_DENIED"}}"#,
            Error::Rejected("Your API key was reported as leaked. Please use another API key.".into()),
        ),
        // OpenRouter, DeepSeek, Groq
        (402, r#"{"error":{"code":402,"message":"Insufficient credits"}}"#, Error::NoCredit),
        (402, r#"{"error":{"message":"Insufficient Balance","type":"unknown_error"}}"#, Error::NoCredit),
        (498, r#"{"error":{"message":"Flex tier capacity exceeded","type":"capacity"}}"#, Error::Busy),
        (403, "", Error::WrongKey),
        (504, "", Error::Slow),
        (413, r#"{"error":{"message":"Request too large"}}"#, Error::Rejected("Request too large".into())),
        (418, "<html>teapot</html>", Error::Refused(418)),
        // Ordinary rate limits whose words point at a billing page (as services send them; their
        // docs quote no full text): still "too many", never "no credit".
        (
            429,
            r#"{"error":{"message":"Rate limit reached for model `llama-3.3-70b-versatile` in organization `org_x` service tier `on_demand` on tokens per minute (TPM): Limit 6000, Used 5800, Requested 900. Please try again in 7s. Need more tokens? Upgrade to Dev Tier today at https://console.groq.com/settings/billing","type":"tokens","code":"rate_limit_exceeded"}}"#,
            Error::Busy,
        ),
        (
            429,
            r#"{"error":{"code":429,"message":"You exceeded your current quota, please check your plan and billing details. For more information on this error, head to: https://ai.google.dev/gemini-api/docs/rate-limits.","status":"RESOURCE_EXHAUSTED"}}"#,
            Error::Busy,
        ),
        (
            429,
            r#"{"error":{"message":"Rate limit reached for gpt-4o-mini on requests per min (RPM): Limit 3. You can increase your rate limit by adding a payment method to your account at https://platform.openai.com/account/billing.","type":"requests","code":"rate_limit_exceeded"}}"#,
            Error::Busy,
        ),
        (
            400,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"You have reached your specified API usage limits. You will regain access on 2026-12-01 at 00:00 UTC."}}"#,
            Error::NoCredit,
        ),
    ];
    for (status, body, want) in cases {
        assert_eq!(&classify(*status, body, false), want, "{status} {body}");
    }
    // A helper on this PC says what's wrong itself ("needs more memory"); online, "having trouble".
    let memory = r#"{"error":"model requires more system memory (9.1 GiB) than is available (6.0 GiB)"}"#;
    assert!(matches!(classify(500, memory, true), Error::Rejected(m) if m.contains("more system memory")));
    assert_eq!(classify(500, memory, false), Error::Down);
    // Each says something different, and none blames the internet for a key or credit.
    let texts: Vec<String> = [
        Error::NotRunning,
        Error::Unreachable,
        Error::WrongKey,
        Error::NoCredit,
        Error::Busy,
        Error::Down,
        Error::NoModels,
        Error::NotService,
        Error::NoModel(vec![]),
    ]
    .iter()
    .map(Error::to_string)
    .collect();
    for (i, t) in texts.iter().enumerate() {
        assert!(texts.iter().skip(i + 1).all(|u| u != t), "{t}");
        assert!(i == 1 || !t.contains("internet"), "{t}");
    }
    assert!(!Error::Refused(503).to_string().contains("another model"));
}

#[test]
fn a_services_own_words_are_short_and_plain() {
    let long = format!(r#"{{"error":{{"message":"a\u0007b\n  c {}"}}}}"#, "x".repeat(500));
    let Error::Rejected(m) = classify(400, &long, false) else { panic!() };
    assert!(m.starts_with("ab c x") && m.chars().count() == 201 && m.ends_with('…'), "{m}");
    // The key never shows, even when a service repeats it.
    let (address, _) = serve(vec![reply(400, r#"{"error":{"message":"Bad request with key sk-test-123 in it"}}"#)]);
    let got = helper(&kinds()[0], &address, Duration::from_secs(5)).pick(&request::sample());
    let Err(Error::Rejected(m)) = got else { panic!("{got:?}") };
    assert!(!m.contains("sk-test-123"), "{m}");
}

#[test]
fn a_used_up_quota_isnt_waited_for() {
    for p in kinds() {
        let quota = || Reply {
            headers: "retry-after: 0\r\n",
            ..reply(429, r#"{"error":{"type":"insufficient_quota","code":"insufficient_quota","message":"quota"}}"#)
        };
        let (got, seen) = ask_with(&p, vec![quota(), reply(200, wrapped(p.kind, PICKS))]);
        assert_eq!((got, seen.len()), (Err(Error::NoCredit), 1), "{}", p.id);
        let daily = || Reply {
            headers: "retry-after: 0\r\n",
            ..reply(429, r#"{"error":{"code":"quota_exceeded","message":"You have exceeded your daily quota."}}"#)
        };
        let (got, seen) = ask_with(&p, vec![daily(), reply(200, wrapped(p.kind, PICKS))]);
        assert_eq!((got, seen.len()), (Err(Error::Busy), 1), "{}", p.id);
    }
}

#[test]
fn an_error_sent_as_ok_is_an_error_and_not_asked_again() {
    let o = provider("openrouter").unwrap();
    let (got, seen) = ask_with(
        &o,
        vec![
            reply(200, r#"{"error":{"code":402,"message":"Insufficient credits"}}"#),
            reply(200, wrapped(o.kind, PICKS)),
        ],
    );
    assert_eq!((got, seen.len()), (Err(Error::NoCredit), 1));
    let (got, seen) = ask_with(&o, vec![reply(200, r#"{"choices":[]}"#), reply(200, wrapped(o.kind, PICKS))]);
    assert_eq!((got, seen.len()), (Err(Error::Down), 1), "an empty answer");
}

#[test]
fn a_wrong_address_isnt_called_a_missing_model() {
    for p in kinds() {
        // Nothing at the model list's address: not this kind of service.
        let (address, _) = serve(vec![reply(404, "<html>Not found</html>")]);
        assert_eq!(helper(&p, &address, Duration::from_secs(5)).models(), Err(Error::NotService), "{}", p.id);
        let (address, _) = serve(vec![reply(200, "<html>a router's page</html>")]);
        assert_eq!(helper(&p, &address, Duration::from_secs(5)).models(), Err(Error::NotService), "{}", p.id);
        // Asking there: also not a missing model.
        let (got, seen) = ask_with(&p, vec![reply(404, "{}"), reply(404, "{}")]);
        assert_eq!((got, seen.len()), (Err(Error::NotService), 2), "{}", p.id);
    }
}

#[test]
fn no_model_to_use_says_to_download_one() {
    let p = provider("ollama").unwrap();
    let (address, _) = serve(vec![reply(200, r#"{"models":[]}"#)]);
    assert_eq!(helper(&p, &address, Duration::from_secs(5)).models(), Err(Error::NoModels));
    let o = provider("openai").unwrap();
    let only = r#"{"data":[{"id":"text-embedding-3-small"},{"id":"whisper-1"},{"id":"tts-1"},{"id":"dall-e-3"},{"id":"omni-moderation-latest"}]}"#;
    let (address, _) = serve(vec![reply(200, only)]);
    assert_eq!(helper(&o, &address, Duration::from_secs(5)).models(), Err(Error::NoModels));
    assert!(Error::NoModels.to_string().contains("Download"));
    assert!(!can_chat("meta-llama/llama-guard-4-12b") && !can_chat("nomic-embed-text:latest") && can_chat("qwen3:8b"));
}

#[test]
fn the_status_line_follows_the_service() {
    let ollama = provider("ollama").unwrap();
    let (address, _) = serve(vec![reply(200, r#"{"models":[{"name":"qwen3:8b"}]}"#)]);
    assert_eq!(status(&ollama, &address, None), Status::Ready { models: vec!["qwen3:8b".into()] });
    let (address, _) = serve(vec![reply(200, r#"{"models":[]}"#)]);
    assert_eq!(status(&ollama, &address, None), Status::NoModels);
    let nobody = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    // Not answering on this PC: installed (its program is there) or not.
    let mut gone = ollama.clone();
    gone.installed = vec![r"C:\nowhere\backsight-test\ollama app.exe".into()];
    assert_eq!(status(&gone, &nobody, None), Status::NotInstalled);
    let mut there = ollama.clone();
    let exe = std::env::current_exe().unwrap().display().to_string();
    there.installed = vec![exe.clone()];
    there.start = vec![local::Program { path: exe, args: vec![] }];
    assert_eq!(status(&there, &nobody, None), Status::NotRunning { startable: true });
    let home = Provider { address: "http://192.168.1.20:11434".into(), ..there.clone() };
    assert!(!local::on_this_pc(&home, ""), "another PC: its program can't be started from here");
    // Online: a key first, then whether the service takes it.
    let openai = provider("openai").unwrap();
    assert_eq!(status(&openai, "", None), Status::NeedsKey);
    assert_eq!(status(&openai, "http://api.openai.com/v1", None), Status::NeedsKey, "the key first, then the address");
    let (address, _) = serve(vec![reply(401, r#"{"error":{"code":"invalid_api_key","message":"Incorrect API key"}}"#)]);
    assert_eq!(
        status(&openai, &address, Some("sk-x".into())),
        Status::Problem { message: Error::WrongKey.to_string(), slow: false }
    );
    let (address, _) = serve(vec![reply(200, r#"{"data":[{"id":"gpt-5-mini"}]}"#)]);
    assert_eq!(status(&openai, &address, Some("sk-x".into())), Status::Ready { models: vec!["gpt-5-mini".into()] });
    // What the page gets.
    let json = serde_json::to_value(Status::Problem { message: "m".into(), slow: true }).unwrap();
    assert_eq!(json, serde_json::json!({ "state": "problem", "message": "m", "slow": true }));
    assert_eq!(serde_json::to_value(Status::NotInstalled).unwrap(), serde_json::json!({ "state": "notInstalled" }));
}

#[test]
fn ollama_downloads_a_model_with_progress() {
    let p = provider("ollama").unwrap();
    let lines = [
        r#"{"status":"pulling manifest"}"#,
        r#"{"status":"pulling a","digest":"sha256:a","total":1000,"completed":0}"#,
        r#"{"status":"pulling a","digest":"sha256:a","total":1000,"completed":600}"#,
        r#"{"status":"pulling b","digest":"sha256:b","total":200}"#,
        r#"{"status":"pulling a","digest":"sha256:a","total":1000,"completed":1000}"#,
        r#"{"status":"pulling b","digest":"sha256:b","total":200,"completed":200}"#,
        r#"{"status":"verifying sha256 digest"}"#,
        r#"{"status":"writing manifest"}"#,
        r#"{"status":"success"}"#,
    ]
    .join("\n");
    let (address, seen) = serve(vec![reply(200, lines.clone())]);
    let mut steps = Vec::new();
    helper(&p, &address, Duration::from_secs(5))
        .pull("qwen3:8b", &AtomicBool::new(false), &mut |d, t| steps.push((d, t)))
        .unwrap();
    assert_eq!(steps, [(0, 1000), (600, 1000), (600, 1200), (1000, 1200), (1200, 1200)]);
    let req = &seen.lock().unwrap()[0];
    assert!(req.starts_with("POST /api/pull ") && req.contains(r#""model":"qwen3:8b""#), "{req}");
    // Its error line, said plainly; the end without "success" is not success.
    let (address, _) = serve(vec![reply(
        200,
        r#"{"status":"pulling manifest"}
{"error":"pull model manifest: file does not exist"}"#,
    )]);
    let got = helper(&p, &address, Duration::from_secs(5)).pull("nope", &AtomicBool::new(false), &mut |_, _| {});
    assert!(matches!(got, Err(Error::Rejected(m)) if m.contains("file does not exist")));
    let (address, _) = serve(vec![reply(200, r#"{"status":"pulling manifest"}"#)]);
    let got = helper(&p, &address, Duration::from_secs(5)).pull("m", &AtomicBool::new(false), &mut |_, _| {});
    assert_eq!(got, Err(Error::Down));
    // Stopping.
    let (address, _) = serve(vec![reply(200, lines)]);
    let stop = AtomicBool::new(false);
    let got = helper(&p, &address, Duration::from_secs(5)).pull("m", &stop, &mut |_, _| stop.store(true, Relaxed));
    assert_eq!(got, Err(Error::Stopped));
    // Not running.
    let nobody = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    let got = helper(&p, &nobody, Duration::from_secs(5)).pull("m", &AtomicBool::new(false), &mut |_, _| {});
    assert_eq!(got, Err(Error::NotRunning));
}

#[test]
fn lm_studio_downloads_a_model_with_progress() {
    let p = provider("lmstudio").unwrap();
    let (address, seen) = serve(vec![
        reply(200, r#"{"job_id":"job_1","status":"downloading","total_size_bytes":100,"started_at":"x"}"#),
        reply(200, r#"{"job_id":"job_1","status":"downloading","total_size_bytes":100,"downloaded_bytes":40}"#),
        reply(200, r#"{"job_id":"job_1","status":"completed","total_size_bytes":100,"downloaded_bytes":100}"#),
    ]);
    let mut steps = Vec::new();
    let s = helper(&p, &format!("{address}/v1"), Duration::from_secs(5));
    s.pull("qwen/qwen3-8b", &AtomicBool::new(false), &mut |d, t| steps.push((d, t))).unwrap();
    assert_eq!(steps, [(40, 100)]);
    let seen = seen.lock().unwrap();
    assert!(seen[0].starts_with("POST /api/v1/models/download ") && seen[0].contains("qwen/qwen3-8b"), "{}", seen[0]);
    assert!(seen[1].starts_with("GET /api/v1/models/download/status/job_1 "), "{}", seen[1]);
    // Already there; an old LM Studio; a failed one; a job id that isn't plain.
    let (address, seen) = serve(vec![reply(200, r#"{"status":"already_downloaded"}"#)]);
    helper(&p, &address, Duration::from_secs(5)).pull("m", &AtomicBool::new(false), &mut |_, _| {}).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
    let (address, _) = serve(vec![reply(404, "{}")]);
    let got = helper(&p, &address, Duration::from_secs(5)).pull("m", &AtomicBool::new(false), &mut |_, _| {});
    assert!(matches!(got, Err(Error::Address(m)) if m.contains("Update LM Studio")));
    // With its own words (a model it doesn't know), those instead.
    let (address, _) = serve(vec![reply(404, r#"{"error":{"message":"Model not found: qwen/nope"}}"#)]);
    let got = helper(&p, &address, Duration::from_secs(5)).pull("m", &AtomicBool::new(false), &mut |_, _| {});
    assert_eq!(got, Err(Error::Rejected("Model not found: qwen/nope".into())));
    let (address, _) = serve(vec![reply(200, r#"{"job_id":"j","status":"failed"}"#)]);
    let got = helper(&p, &address, Duration::from_secs(5)).pull("m", &AtomicBool::new(false), &mut |_, _| {});
    assert!(matches!(got, Err(Error::Rejected(_))));
    let (address, seen) = serve(vec![reply(200, r#"{"job_id":"../x?y","status":"downloading"}"#)]);
    let got = helper(&p, &address, Duration::from_secs(5)).pull("m", &AtomicBool::new(false), &mut |_, _| {});
    assert_eq!((got, seen.lock().unwrap().len()), (Err(Error::BadAnswer), 1));
    // Stopping stops following it.
    let (address, _) =
        serve(vec![reply(200, r#"{"job_id":"j","status":"downloading","total_size_bytes":9,"downloaded_bytes":1}"#)]);
    let stop = AtomicBool::new(false);
    let got = helper(&p, &address, Duration::from_secs(5)).pull("m", &stop, &mut |_, _| stop.store(true, Relaxed));
    assert_eq!(got, Err(Error::Stopped));
}

#[test]
fn a_rate_limit_pointing_at_billing_is_still_waited_for_once() {
    let groq = provider("groq").unwrap();
    let limit = || Reply {
        headers: "retry-after: 0\r\n",
        ..reply(
            429,
            r#"{"error":{"message":"Rate limit reached. Upgrade to Dev Tier today at https://console.groq.com/settings/billing","type":"tokens","code":"rate_limit_exceeded"}}"#,
        )
    };
    let (got, seen) = ask_with(&groq, vec![limit(), reply(200, wrapped(groq.kind, PICKS))]);
    assert_eq!((got.map(|p| p.len()), seen.len()), (Ok(1), 2));
}

#[test]
fn a_download_that_stops_getting_anywhere_says_so() {
    // Answers, sends one line, then nothing.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let Ok((mut s, _)) = listener.accept() else { return };
        let mut reader = BufReader::new(s.try_clone().unwrap());
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 2 {
            line.clear();
        }
        let _ =
            write!(s, "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\ntransfer-encoding: chunked\r\n\r\n");
        let first = "{\"status\":\"pulling manifest\"}\n";
        let _ = write!(s, "{:x}\r\n{first}\r\n", first.len());
        let _ = s.flush();
        std::thread::sleep(Duration::from_secs(4));
    });
    let p = provider("ollama").unwrap();
    let got = helper(&p, &address, Duration::from_millis(800)).pull("m", &AtomicBool::new(false), &mut |_, _| {});
    assert_eq!(got, Err(Error::Stalled), "not \"isn't running\"");
}

#[test]
fn only_a_helper_with_a_download_downloads() {
    let o = provider("openai").unwrap();
    let got =
        helper(&o, "http://127.0.0.1:9", Duration::from_secs(1)).pull("m", &AtomicBool::new(false), &mut |_, _| {});
    assert!(matches!(got, Err(Error::Address(_))));
}

#[test]
fn model_lists_come_from_the_service_preferred_first() {
    let p = provider("ollama").unwrap();
    let tags =
        r#"{"models":[{"name":"zephyr:7b"},{"name":"llama3.1:8b"},{"name":"qwen3:8b"},{"name":"qwen3-coder:30b"}]}"#;
    let (address, seen) = serve(vec![reply(200, tags)]);
    let models = helper(&p, &address, Duration::from_secs(5)).models().unwrap();
    assert_eq!(models, ["qwen3:8b", "llama3.1:8b", "qwen3-coder:30b", "zephyr:7b"]);
    assert!(seen.lock().unwrap()[0].starts_with("GET /api/tags "));
    let o = provider("openai").unwrap();
    let (address, _) = serve(vec![reply(200, r#"{"data":[{"id":"whisper-1"},{"id":"gpt-5-mini"}]}"#)]);
    assert_eq!(helper(&o, &address, Duration::from_secs(5)).models().unwrap(), ["gpt-5-mini"], "no speech model");
    // A long list (OpenRouter's) is bigger than any answer may be, and still read.
    let blurb = "x".repeat(answer::MOST_BYTES);
    let big = format!(r#"{{"data":[{{"id":"gpt-5-mini","description":"{blurb}"}}]}}"#);
    let (address, _) = serve(vec![reply(200, big)]);
    assert_eq!(helper(&o, &address, Duration::from_secs(5)).models().unwrap(), ["gpt-5-mini"]);
    let (address, _) = serve(vec![reply(200, "x".repeat(MODELS_BYTES + 1))]);
    assert_eq!(helper(&o, &address, Duration::from_secs(5)).models(), Err(Error::TooBig));
}

#[test]
fn a_model_thats_gone_offers_the_others() {
    let p = provider("ollama").unwrap();
    let (got, seen) = ask_with(
        &p,
        vec![reply(404, r#"{"error":"model not found"}"#), reply(200, r#"{"models":[{"name":"qwen3:8b"}]}"#)],
    );
    assert_eq!(got, Err(Error::NoModel(vec!["qwen3:8b".into()])));
    assert_eq!(seen.len(), 2);
    assert!(got.unwrap_err().to_string().contains("qwen3:8b"));
}

#[test]
fn redirects_are_never_followed() {
    for p in kinds() {
        let (address, seen) = serve(vec![
            Reply { headers: "location: http://203.0.113.9/steal\r\n", ..reply(302, "") },
            reply(200, wrapped(p.kind, PICKS)),
        ]);
        let got = helper(&p, &address, Duration::from_secs(5)).pick(&request::sample());
        assert_eq!(got, Err(Error::Refused(302)), "{}", p.id);
        assert_eq!(seen.lock().unwrap().len(), 1, "{}: nothing sent to where it pointed", p.id);
    }
}

#[test]
fn a_key_no_header_can_carry_is_refused_not_a_crash() {
    let o = provider("openai").unwrap();
    for bad in ["sk-\u{7}x", "sk x", "sk-é", "sk\r\nx: y"] {
        assert!(!key_looks_right(bad), "{bad:?}");
        assert!(matches!(connect(&o, "m", "", Some(bad.into())), Err(Error::WrongKey)), "{bad:?}");
    }
    assert!(key_looks_right("sk-proj-AbC_123.xyz"));
    // Even past the check, a broken header gives an error, never a panic.
    let (address, _) = serve(vec![]);
    let base = check_address(&address).unwrap();
    let s = connect_with(&o, "m", base, Some("bad\u{1}key".into()), Duration::from_secs(2), LONGEST_WAIT).unwrap();
    assert_eq!(s.pick(&request::sample()), Err(Error::WrongKey));
}

#[test]
fn ollama_cloud_models_count_as_online() {
    let p = provider("ollama").unwrap();
    let tags = r#"{"models":[{"name":"qwen3:8b"},{"name":"gpt-oss:120b-cloud"},{"name":"glm-5:cloud"},
        {"name":"kimi:latest","remote_host":"https://ollama.com:443"}]}"#;
    let (address, _) = serve(vec![reply(200, tags)]);
    assert_eq!(helper(&p, &address, Duration::from_secs(5)).models().unwrap(), ["qwen3:8b"]);
    let (address, seen) = serve(vec![reply(200, wrapped(p.kind, PICKS))]);
    let mut s = helper(&p, &address, Duration::from_secs(5));
    s.model = "gpt-oss:120b-cloud".into();
    assert!(matches!(s.pick(&request::sample()), Err(Error::Address(_))));
    assert!(seen.lock().unwrap().is_empty(), "nothing sent");
    assert!(runs_here(&p, "", "qwen3:8b") && runs_here(&p, "", ""));
    assert!(!runs_here(&p, "", "gpt-oss:120b-cloud"), "a cloud model is online");
    assert!(!runs_here(&p, "https://ollama.example.com", "qwen3:8b"), "an online address is online");
    let mut proxy = provider("openai").unwrap();
    assert!(!runs_here(&proxy, "http://192.168.1.5:4000/v1", "m"), "a keyed kind at home may forward online");
    proxy.key = false;
    assert!(runs_here(&proxy, "http://192.168.1.5:4000/v1", "m"));
}

#[test]
fn gemini_model_ids_lose_their_models_prefix() {
    let g = provider("gemini").unwrap();
    let (address, _) = serve(vec![reply(200, r#"{"data":[{"id":"models/gemini-2.5-flash"},{"id":"models/zzz"}]}"#)]);
    assert_eq!(helper(&g, &address, Duration::from_secs(5)).models().unwrap(), ["gemini-2.5-flash", "zzz"]);
}

#[test]
fn test_and_model_lists_dont_wait_long() {
    let (address, _) = serve(vec![Reply { wait: Duration::from_secs(40), ..reply(200, "{}") }]);
    let o = Provider { address: address.clone(), key: false, ..provider("lmstudio").unwrap() };
    let started = Instant::now();
    // The quick connection for a local address waits 3 minutes at most (a model loading); a 429 wait is capped at 5 s.
    let s = connect_quick(&o, "m", &address, None).unwrap();
    assert_eq!((s.longest_wait, QUICK_LOCAL), (QUICK_WAIT, Duration::from_secs(180)));
    drop(s);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(QUICK_ONLINE < ONLINE_TIMEOUT && QUICK_LOCAL < LOCAL_TIMEOUT);
}

#[test]
fn http_is_only_for_this_pc_and_the_home_network() {
    for ok in [
        "http://localhost:11434",
        "http://127.0.0.1:1234/v1",
        "http://[::1]:11434",
        "http://192.168.1.20:11434",
        "http://10.0.0.5",
        "http://172.16.3.4",
        "http://gaming-pc:11434",
        "http://nas.local:11434",
        "http://box.home.arpa",
        "http://[fd00::1]:11434",
        "https://api.openai.com/v1",
        "https://203.0.113.9/v1",
    ] {
        assert!(check_address(ok).is_ok(), "{ok}");
    }
    for bad in [
        "http://api.openai.com/v1",
        "http://8.8.8.8:11434",
        "http://172.32.0.1",
        "http://[2001:db8::1]",
        "ftp://localhost",
        "localhost:11434",
        "",
        "https://user:pass@api.openai.com/v1",
        "https://generativelanguage.googleapis.com/v1beta/openai?key=abc",
        "https://api.openai.com/v1#x",
    ] {
        assert!(matches!(check_address(bad), Err(Error::Address(_))), "{bad}");
    }
    let local = |a: &str| is_local(&check_address(a).unwrap());
    assert!(local("http://localhost:11434") && !local("https://api.anthropic.com/v1"));
}

#[test]
fn a_service_needing_a_key_wont_start_without_one() {
    let o = provider("openai").unwrap();
    assert!(matches!(connect(&o, "m", "", None), Err(Error::NoKey)));
    assert!(matches!(connect(&o, "m", "", Some("  ".into())), Err(Error::NoKey)));
    assert!(connect(&provider("ollama").unwrap(), "m", "", None).is_ok());
}

#[test]
fn every_provider_is_complete_and_explained() {
    let glossary: serde_json::Value = serde_json::from_str(include_str!("../../../content/glossary.en.json")).unwrap();
    let all = providers();
    assert!(all.len() >= 3);
    assert!((1_000_000_000..100_000_000_000).contains(&smart_from()), "a size between small and big models");
    for p in &all {
        assert!(glossary.get(&p.glossary).is_some(), "{}: no glossary entry {}", p.id, p.glossary);
        assert!(check_address(&p.address).is_ok(), "{}", p.id);
        assert!(!p.data.is_empty() && !p.name.is_empty(), "{}", p.id);
        assert_eq!(p.key, !is_local(&check_address(&p.address).unwrap()), "{}: online ones need a key", p.id);
        assert!(p.kind != Kind::Messages || !p.version.is_empty(), "{}", p.id);
        // Sites open in the browser only over https; a helper on this PC has a place to get it.
        for url in [&p.key_url, &p.get_url, &p.terms].into_iter().filter(|u| !u.is_empty()) {
            assert!(url.starts_with("https://"), "{}: {url}", p.id);
        }
        assert_eq!(p.key, !p.key_url.is_empty(), "{}: a key, and where to get one", p.id);
        if !p.key {
            assert!(
                !p.get_url.is_empty() && !p.installed.is_empty() && !p.start.is_empty(),
                "{}: where to get it and how to start it",
                p.id
            );
            let d = p.download.as_ref().unwrap_or_else(|| panic!("{}: a model to download", p.id));
            assert!(!d.model.is_empty() && d.size.contains("GB"), "{}", p.id);
            assert!(can_chat(&d.model) && rank(vec![d.model.clone()], &p.models) == [d.model.clone()], "{}", p.id);
        }
    }
    for id in [
        "ai-provider-off",
        "shorts-ai",
        "shorts-ai-model",
        "shorts-ai-address",
        "shorts-ai-key",
        "shorts-ai-status",
        "shorts-ai-start",
        "shorts-ai-download",
        "ai-model-best",
        "ai-model-quick",
        "ai-model-smart",
        "ai-fit-fast",
        "ai-fit-slower",
        "ai-fit-too-big",
        "ai-fit-snug",
        "ai-memory-saving",
    ] {
        assert!(glossary.get(id).is_some(), "no glossary entry {id}");
    }
}

/// Where the helpers on this PC stand: `cargo test -p backsight-ai -- --ignored --nocapture status`.
#[test]
#[ignore = "reads the helpers installed on this PC"]
fn the_status_of_the_helpers_on_this_pc() {
    for id in ["ollama", "lmstudio"] {
        let p = provider(id).unwrap();
        eprintln!(
            "{id}: installed {}, starter {:?}, {:?}",
            local::installed(&p),
            local::starter(&p).map(|(path, _)| path),
            status(&p, "", None)
        );
    }
}

/// A real check against Ollama on this PC: `cargo test -p backsight-ai -- --ignored --nocapture`
/// (set `BACKSIGHT_OLLAMA_MODEL` to pick a model; on a CPU it can take minutes).
#[test]
#[ignore = "needs Ollama running with a model on this PC"]
fn the_ollama_on_this_pc_answers() {
    let p = provider("ollama").unwrap();
    let model = match std::env::var("BACKSIGHT_OLLAMA_MODEL") {
        Ok(m) => m,
        Err(_) => connect(&p, "", "", None).unwrap().models().unwrap().into_iter().next().expect("a model in Ollama"),
    };
    let service = connect(&p, &model, "", None).unwrap();
    let picks = service.pick(&request::sample()).unwrap_or_else(|e| panic!("{model}: {e}"));
    eprintln!("{model}: {picks:#?}");
}

/// One streamed answer: lines sent with `gap` between them, then the connection held open for
/// `hold` (a service that got stuck) before it closes.
struct Streamed {
    lines: Vec<String>,
    gap: Duration,
    hold: Duration,
}

/// A fake service streaming `answers` in turn, one per connection; returns its address and the
/// requests it got.
fn serve_streams(answers: Vec<Streamed>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for a in answers {
            let Ok((mut s, _)) = listener.accept() else { return };
            let log = log.clone();
            // Each on its own, so a stuck one doesn't hold up the next.
            std::thread::spawn(move || {
                let mut reader = BufReader::new(s.try_clone().unwrap());
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                let _ = std::io::Read::read_exact(&mut reader, &mut body);
                log.lock().unwrap().push(format!("{head}\r\n{}", String::from_utf8_lossy(&body)));
                let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n");
                for l in a.lines {
                    let _ = writeln!(s, "{l}");
                    let _ = s.flush();
                    std::thread::sleep(a.gap);
                }
                std::thread::sleep(a.hold);
            });
        }
    });
    (address, seen)
}

/// `text` in `kind`'s stream lines, a few characters each.
fn stream_lines(kind: Kind, text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut lines: Vec<String> = chars
        .chunks(12)
        .map(|c| {
            let piece: String = c.iter().collect();
            match kind {
                Kind::Ollama => serde_json::json!({ "message": { "content": piece }, "done": false }).to_string(),
                Kind::Openai => format!("data: {}\n", serde_json::json!({ "choices": [{ "delta": { "content": piece } }] })),
                Kind::Messages => format!(
                    "event: content_block_delta\ndata: {}\n",
                    serde_json::json!({ "type": "content_block_delta", "delta": { "type": "text_delta", "text": piece } })
                ),
            }
        })
        .collect();
    lines.push(match kind {
        Kind::Ollama => r#"{"message":{"content":""},"done":true,"done_reason":"stop"}"#.into(),
        Kind::Openai => "data: [DONE]\n".into(),
        Kind::Messages => "event: message_stop\ndata: {\"type\":\"message_stop\"}\n".into(),
    });
    lines
}

fn good_stream(kind: Kind) -> Streamed {
    Streamed { lines: stream_lines(kind, PICKS), gap: Duration::from_millis(5), hold: Duration::ZERO }
}

/// Half an answer, then nothing (the connection stays open).
fn stuck_stream(kind: Kind) -> Streamed {
    let mut lines = stream_lines(kind, PICKS);
    lines.truncate(3);
    Streamed { lines, gap: Duration::from_millis(5), hold: Duration::from_secs(4) }
}

#[test]
fn every_kind_streams_its_answer_and_says_how_far_it_is() {
    for p in kinds() {
        let (address, seen) = serve_streams(vec![good_stream(p.kind)]);
        let mut heard = Vec::new();
        let got = helper(&p, &address, Duration::from_secs(5))
            .pick_some_live(&request::sample(), &mut |part, parts, h| heard.push((part, parts, h)));
        assert_eq!(got.map(|(picks, _)| picks.len()), Ok(1), "{}", p.id);
        assert!(seen.lock().unwrap()[0].contains("\"stream\":true"), "{}: asked to stream", p.id);
        assert_eq!(heard.first(), Some(&(0, 1, Heard::Asking { retry: false })), "{}", p.id);
        let words: Vec<usize> = heard
            .iter()
            .filter_map(|(_, _, h)| if let Heard::Writing { words, .. } = h { Some(*words) } else { None })
            .collect();
        assert!(
            words.len() > 5 && words.windows(2).all(|w| w[0] <= w[1]),
            "{}: words grow as written: {words:?}",
            p.id
        );
        assert!(
            matches!(heard.last(), Some((0, 1, Heard::Answered { chunks, .. })) if *chunks == words.len()),
            "{}: {heard:?}",
            p.id
        );
    }
}

#[test]
fn an_answer_stuck_midway_is_asked_once_more_then_given_up() {
    for p in kinds() {
        let quick = |address: &str| helper(&p, address, Duration::from_millis(600));
        // Stuck once: the second answer is used.
        let (address, seen) = serve_streams(vec![stuck_stream(p.kind), good_stream(p.kind)]);
        let mut retried = false;
        let got = quick(&address)
            .pick_some_live(&request::sample(), &mut |_, _, h| retried |= h == Heard::Asking { retry: true });
        assert_eq!((got.map(|(p, _)| p.len()), seen.lock().unwrap().len(), retried), (Ok(1), 2, true), "{}", p.id);
        // Stuck twice: given up with a plain reason, and no third ask.
        let (address, seen) = serve_streams(vec![stuck_stream(p.kind), stuck_stream(p.kind), good_stream(p.kind)]);
        let started = Instant::now();
        let got = quick(&address).pick(&request::sample());
        assert_eq!((got, seen.lock().unwrap().len()), (Err(Error::Stuck), 2), "{}", p.id);
        assert!(started.elapsed() < Duration::from_secs(4), "{}: never an endless wait", p.id);
    }
    assert!(Error::Stuck.to_string().contains("stopped answering"));
}

#[test]
fn keep_alives_alone_dont_count_as_progress() {
    // A service that started answering, then sends only pings: stopped after the stall time even
    // though bytes keep coming.
    let p = provider("anthropic").unwrap();
    let mut lines = stream_lines(Kind::Messages, PICKS);
    lines.truncate(2);
    lines.extend(std::iter::repeat_n("event: ping\ndata: {\"type\": \"ping\"}\n".to_owned(), 40));
    let pinging = || Streamed { lines: lines.clone(), gap: Duration::from_millis(100), hold: Duration::ZERO };
    let (address, _) = serve_streams(vec![pinging(), pinging()]);
    let started = Instant::now();
    let got = helper(&p, &address, Duration::from_millis(700)).pick(&request::sample());
    assert_eq!(got, Err(Error::Stuck));
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}

#[test]
fn keep_alives_before_any_words_end_as_slow() {
    let p = provider("anthropic").unwrap();
    let lines: Vec<String> = std::iter::repeat_n(
        "event: ping
data: {\"type\": \"ping\"}
"
        .to_owned(),
        40,
    )
    .collect();
    let pinging = || Streamed { lines: lines.clone(), gap: Duration::from_millis(100), hold: Duration::ZERO };
    let (address, _) = serve_streams(vec![pinging(), pinging()]);
    let started = Instant::now();
    let got = helper(&p, &address, Duration::from_millis(700)).pick(&request::sample());
    assert_eq!(got, Err(Error::Slow));
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}

#[test]
fn patience_never_shortens_the_usual_wait() {
    let p = provider("ollama").unwrap();
    let s = helper(&p, "http://127.0.0.1:9", LOCAL_TIMEOUT).with_patience(Duration::ZERO).unwrap();
    assert_eq!(s.wait, LOCAL_TIMEOUT, "a model never timed before still gets the usual 10 minutes");
    assert_eq!(s.with_patience(Duration::from_secs(1800)).unwrap().wait, Duration::from_secs(1800));
}

#[test]
fn a_service_refusing_streamed_json_is_asked_without_streaming() {
    let p = provider("groq").unwrap();
    let refused =
        reply(400, r#"{"error":{"message":"stream is not supported with json mode","type":"invalid_request_error"}}"#);
    let (address, seen) = serve(vec![refused, reply(200, wrapped(p.kind, PICKS))]);
    assert!(helper(&p, &address, Duration::from_secs(5)).pick(&request::sample()).is_ok());
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen[1].contains(r#""stream":false"#), "{}", seen[1]);
}

#[test]
fn a_too_many_requests_wait_is_heard() {
    let p = provider("openai").unwrap();
    let busy = Reply { headers: "retry-after: 1\r\n", ..reply(429, "{}") };
    let (address, _) = serve(vec![busy, reply(200, wrapped(p.kind, PICKS))]);
    let mut heard = Vec::new();
    let got =
        helper(&p, &address, Duration::from_secs(5)).pick_some_live(&request::sample(), &mut |_, _, h| heard.push(h));
    assert!(got.is_ok());
    assert!(heard.contains(&Heard::Waiting { seconds: 1 }), "{heard:?}");
}

#[test]
fn ollama_loads_the_model_first_with_the_same_settings() {
    let p = provider("ollama").unwrap();
    let loaded = Streamed {
        lines: vec![
            r#"{"model":"test-model","message":{"role":"assistant","content":""},"done_reason":"load","done":true}"#
                .into(),
        ],
        gap: Duration::ZERO,
        hold: Duration::ZERO,
    };
    let (address, seen) = serve_streams(vec![loaded, good_stream(Kind::Ollama)]);
    let mut service = helper(&p, &address, Duration::from_secs(5));
    service.load_first = true;
    let mut heard = Vec::new();
    let got = service.pick_some_live(&request::sample(), &mut |_, _, h| heard.push(h));
    assert_eq!(got.map(|(p, _)| p.len()), Ok(1));
    let seen = seen.lock().unwrap();
    let body = |r: &str| serde_json::from_str::<serde_json::Value>(r.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    let (load, ask) = (body(&seen[0]), body(&seen[1]));
    assert_eq!((load["messages"].clone(), load["stream"].clone()), (serde_json::json!([]), serde_json::json!(false)));
    assert_eq!(load["options"], ask["options"], "loaded with the context the question needs");
    assert!(matches!(heard[..3], [Heard::Asking { .. }, Heard::Loading, Heard::Loaded { .. }]), "{heard:?}");
}

fn show(layers: u64) -> String {
    serde_json::json!({ "model_info": {
        "general.architecture": "qwen3", "qwen3.block_count": layers, "qwen3.attention.head_count": 32,
        "qwen3.attention.head_count_kv": 8, "qwen3.embedding_length": 4096 },
        "details": { "quantization_level": "Q4_K_M", "parameter_size": "8.2B" } })
    .to_string()
}

#[test]
fn shapes_come_once_per_model_and_a_gone_or_odd_one_has_none() {
    let tags = r#"{"models":[{"name":"qwen3:8b","size":5230000000},{"name":"qwen3:4b","size":2500000000},
        {"name":"gone:1b","size":1},{"name":"nomic-embed-text","size":1},{"name":"odd:2b","size":2}]}"#;
    let p = provider("ollama").unwrap();
    let (address, seen) = serve(vec![
        reply(200, tags),
        reply(200, r#"{"version":"0.40.16"}"#),
        reply(200, show(36)),
        reply(200, show(28)),
        // Removed between the list and its shape.
        reply(404, r#"{"error":"model 'gone:1b' not found"}"#),
        reply(200, r#"{"model_info":"what"}"#),
        // The second time: the list only, every shape remembered.
        reply(200, tags),
    ]);
    let s = helper(&p, &address, Duration::from_secs(5));
    let got = s.shapes().unwrap();
    let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["qwen3:4b", "qwen3:8b", "gone:1b", "odd:2b"], "preferred first, no embeddings");
    assert!(got[0].1.as_ref().is_some_and(|s| s.chat));
    assert_eq!(got[0].1.as_ref().map(|s| (s.layers, s.size)), Some((36, 2_500_000_000)));
    assert_eq!(got[1].1.as_ref().map(|s| s.layers), Some(28));
    assert!(got[2].1.is_none() && got[3].1.is_none());
    assert_eq!(s.shapes().unwrap(), got);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 7, "{seen:?}");
    assert!(seen[1].starts_with("GET /api/version ") && seen[2].starts_with("POST /api/show "));
    assert!(seen[2].ends_with(r#"{"model":"qwen3:4b"}"#), "{}", seen[2]);
    assert!(seen[6].starts_with("GET /api/tags "));
}

#[test]
fn an_embedding_model_is_left_out_whatever_its_name() {
    // bge-m3 and all-minilm hold none of the notChat words; Ollama says what they can do.
    let tags = r#"{"models":[{"name":"bge-m3:latest","size":1},{"name":"all-minilm:latest","size":1},
        {"name":"qwen3:8b","size":5230000000}]}"#;
    let embedding = |layers: u64| {
        let mut v: serde_json::Value = serde_json::from_str(&show(layers)).unwrap();
        v["capabilities"] = serde_json::json!(["embedding"]);
        v.to_string()
    };
    let mut chat: serde_json::Value = serde_json::from_str(&show(36)).unwrap();
    chat["capabilities"] = serde_json::json!(["completion", "tools", "thinking"]);
    let p = provider("ollama").unwrap();
    let (address, _) = serve(vec![
        reply(200, tags),
        reply(200, "{}"),
        reply(200, chat.to_string()),
        reply(200, embedding(12)),
        reply(200, embedding(24)),
    ]);
    let got = helper(&p, &address, Duration::from_secs(5)).shapes().unwrap();
    assert_eq!(got.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["qwen3:8b"]);
}

#[test]
fn a_stuck_show_doesnt_hold_the_list() {
    let p = provider("ollama").unwrap();
    let tags = r#"{"models":[{"name":"slow:1b","size":1},{"name":"fine:1b","size":1}]}"#;
    let stuck = Reply { wait: Duration::from_secs(3), ..reply(200, show(1)) };
    let (address, _) = serve(vec![reply(200, tags), reply(200, "{}"), reply(200, show(2)), stuck]);
    let started = Instant::now();
    let got = helper(&p, &address, Duration::from_secs(1)).shapes().unwrap();
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    assert_eq!(got[0].0, "fine:1b");
    assert_eq!(got[0].1.as_ref().map(|s| s.layers), Some(2));
    assert_eq!(got[1], ("slow:1b".into(), None));
    let (address, _) = serve(vec![reply(200, "[1,2]")]);
    assert_eq!(helper(&p, &address, Duration::from_secs(1)).shapes(), Err(Error::NotService));
    let online = helper(&provider("openai").unwrap(), "http://127.0.0.1:9", Duration::from_secs(1));
    assert_eq!(online.shapes(), Ok(vec![]), "only Ollama tells shapes");
}

#[test]
fn test_gets_the_room_a_search_uses_and_never_less_than_the_question_needs() {
    let p = provider("ollama").unwrap();
    let (address, seen) =
        serve(vec![reply(200, wrapped(Kind::Ollama, PICKS)), reply(200, wrapped(Kind::Ollama, PICKS))]);
    let ctx = |least| {
        let s = helper(&p, &address, Duration::from_secs(5)).with_num_ctx_at_least(least);
        s.pick(&request::sample()).unwrap();
        let req = seen.lock().unwrap().last().unwrap().clone();
        let body: serde_json::Value = serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        body["options"]["num_ctx"].clone()
    };
    assert_eq!(ctx(16_384), 16_384, "as much as a search");
    assert_eq!(ctx(100), 8_192, "the question's own need");
}

#[test]
fn a_kept_key_goes_only_to_the_address_it_was_typed_for() {
    let o = provider("openai").unwrap();
    let kept = key_to_keep(&o, "", " sk-real ").unwrap();
    assert_eq!(key_for(&o, "", Some(kept.clone())).as_deref(), Some("sk-real"));
    assert_eq!(
        key_for(&o, "https://api.openai.com:443/v1", Some(kept.clone())).as_deref(),
        Some("sk-real"),
        "same place"
    );
    assert_eq!(key_for(&o, "https://evil.example/v1", Some(kept.clone())), None, "a changed address gets no key");
    let proxy = key_to_keep(&o, "https://proxy.example:4000/v1", "sk-p").unwrap();
    assert_eq!(key_for(&o, "https://proxy.example:4000/v1", Some(proxy.clone())).as_deref(), Some("sk-p"));
    assert_eq!(key_for(&o, "", Some(proxy)), None, "nor back to the service's own");
    // Kept before keys were bound: the service's own address only.
    assert_eq!(key_for(&o, "", Some("sk-old".into())).as_deref(), Some("sk-old"));
    assert_eq!(key_for(&o, "https://evil.example/v1", Some("sk-old".into())), None);
    assert_eq!(key_to_keep(&o, "ftp://x", "k"), None);
}

#[test]
fn a_key_never_goes_over_plain_http_except_to_this_pc() {
    let o = provider("openai").unwrap();
    for home in ["http://gaming-pc:4000/v1", "http://192.168.1.5:4000/v1", "http://box.local/v1"] {
        assert!(matches!(connect_quick(&o, "m", home, Some("sk-x".into())), Err(Error::Address(_))), "{home}");
    }
    assert!(connect_quick(&o, "m", "http://127.0.0.1:4000/v1", Some("sk-x".into())).is_ok());
    assert!(connect_quick(&o, "m", "http://localhost:4000/v1", Some("sk-x".into())).is_ok());
    let lm = provider("lmstudio").unwrap();
    assert!(connect_quick(&lm, "m", "http://192.168.1.5:1234/v1", None).is_ok(), "no key, home network is fine");
}
