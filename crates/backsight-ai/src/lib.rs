//! The optional AI helper for highlights (ADR 0020): Backsight's own picks plus the words said go
//! to a service the user chose (a model on this PC, or an online one with their own key), and
//! better picks, titles and descriptions come back. Text only: never video, sound, file paths or
//! the Windows user name. The only network code of the highlights feature.

pub mod answer;
pub mod fit;
pub mod local;
mod messages;
pub mod ollama;
mod openai;
mod pull;
pub mod request;
mod stream;
#[cfg(test)]
mod tests;

use reqwest::Url;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Read};
use std::time::{Duration, Instant};

/// The services offered, from `content/ai-providers.json`.
pub const PROVIDERS_JSON: &str = include_str!("../../../content/ai-providers.json");

/// How long an online service may take to start answering.
const ONLINE_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// And a model on this PC or the home network: it first reads the whole question, which on a CPU
/// can take minutes ([`Service::with_patience`] waits longer for one seen to be slower).
const LOCAL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// An answer that gets no further for this long is stopped (and asked once more).
pub const STALL: Duration = Duration::from_secs(3 * 60);
/// The longest "too many requests" wait Backsight follows.
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// **Test** answers within these, so the page never waits long. A model on this PC is loaded into
/// memory on its first question, which can take a few minutes on a slow disk.
const QUICK_LOCAL: Duration = Duration::from_secs(180);
const QUICK_ONLINE: Duration = Duration::from_secs(30);
const QUICK_WAIT: Duration = Duration::from_secs(5);
/// The status check (a model list) of a helper on this PC: it answers at once when it runs.
const STATUS_LOCAL: Duration = Duration::from_secs(15);
/// The largest model list read (OpenRouter's lists hundreds of models, with long descriptions).
const MODELS_BYTES: usize = 8 * 1024 * 1024;

/// One service from the providers file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub glossary: String,
    pub kind: Kind,
    /// The default address; the user may give another (`shorts.ai_address`).
    pub address: String,
    /// Preferred models, best first.
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub format: Format,
    /// The Messages API version header (Messages API only).
    #[serde(default)]
    pub version: String,
    /// Whether it needs a key.
    pub key: bool,
    pub key_url: String,
    pub get_url: String,
    /// What happens to the words sent, in plain words, for the consent screen.
    pub data: String,
    /// The service's own page on what it does with what's sent (online services).
    #[serde(default)]
    pub terms: String,
    /// The model Backsight offers to download through the helper's own download.
    #[serde(default)]
    pub download: Option<Download>,
    /// Files that show the helper is installed on this PC (one `*` folder allowed).
    #[serde(default)]
    pub installed: Vec<String>,
    /// How its own program is started, first one there first (helpers on this PC).
    #[serde(default)]
    pub start: Vec<local::Program>,
}

/// A model to download, and its size in plain words ("5.2 GB").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub model: String,
    pub size: String,
}

/// How Backsight talks to a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// `/chat/completions`: OpenAI, Gemini, OpenRouter, Groq, Mistral, DeepSeek, LM Studio.
    Openai,
    /// Ollama's own `/api/chat`, the only one that lets Backsight set how much text the model reads.
    Ollama,
    /// The Messages API.
    Messages,
}

/// How an OpenAI-style service is asked for JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// A strict JSON schema.
    #[default]
    Schema,
    /// Plain JSON mode, for services without schemas.
    Object,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Providers {
    providers: Vec<Provider>,
    /// Words in a model's name that mark one that can't chat.
    not_chat: Vec<String>,
    /// From this many parameters a model on this PC counts as "slower, smarter picks".
    smart_from: u64,
}

/// From this many parameters a model on this PC counts as "slower, smarter picks".
pub fn smart_from() -> u64 {
    providers_file().smart_from
}

fn providers_file() -> &'static Providers {
    static FILE: std::sync::OnceLock<Providers> = std::sync::OnceLock::new();
    FILE.get_or_init(|| serde_json::from_str(PROVIDERS_JSON).expect("content/ai-providers.json is valid"))
}

/// Every service offered.
pub fn providers() -> Vec<Provider> {
    providers_file().providers.clone()
}

/// Whether `model` can chat: its name holds none of the providers file's `notChat` words
/// (embeddings, speech, pictures, safety checks).
pub fn can_chat(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    !providers_file().not_chat.iter().any(|w| m.contains(w.as_str()))
}

/// The service with this id.
pub fn provider(id: &str) -> Option<Provider> {
    providers().into_iter().find(|p| p.id == id)
}

/// Words said, times from the file's start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Said {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// One of Backsight's own picks, with its reasons in plain words.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub start_ms: u64,
    pub end_ms: u64,
    pub score: u32,
    pub reasons: Vec<String>,
}

/// Everything the helper is told. Holds no path or user name: only the game's name.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ask {
    pub game: Option<String>,
    pub duration_ms: u64,
    /// The length the user wants each short.
    pub length_ms: u64,
    /// At most this many picks.
    pub most: usize,
    pub markers_ms: Vec<u64>,
    pub candidates: Vec<Candidate>,
    pub said: Vec<Said>,
    /// What the user said the video is, in words ("a first-person shooter game"; `videoKinds` in
    /// `content/encoders.json`); empty says nothing.
    pub video_kind: String,
    /// What Backsight learned of the game from earlier videos (ADR 0022), a short note in words;
    /// empty says nothing.
    pub known: String,
}

/// A checked pick from the helper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub start_ms: u64,
    pub end_ms: u64,
    pub score: u32,
    pub title: String,
    pub description: String,
    /// Why, in one sentence ("You calmly clutch a 1v3").
    pub why: String,
}

/// What went wrong, in plain words (its `Display`).
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The address is refused; the message says why.
    Address(String),
    NoKey,
    /// The key was refused (wrong, revoked or expired).
    WrongKey,
    /// The helper on this PC or the home network didn't answer: its program isn't running.
    NotRunning,
    /// An online service didn't answer: no internet, or the service is down.
    Unreachable,
    /// No credit left, no billing set up, or a spending limit reached.
    NoCredit,
    /// "Too many requests", still after waiting once, or a limit of the plan for now.
    Busy,
    /// The service is having trouble (a server error, overloaded, an empty answer).
    Down,
    Slow,
    /// Not the JSON asked for, twice.
    BadAnswer,
    TooBig,
    /// The model isn't there (any more); the ones that are, best first.
    NoModel(Vec<String>),
    /// No model that can chat is there (on this PC: none downloaded yet).
    NoModels,
    /// Something answers at the address, but not as this kind of service.
    NotService,
    /// Refused, in the service's own words (cut short, the key never in it).
    Rejected(String),
    /// Another refusal, with its HTTP status only.
    Refused(u16),
    /// The user stopped it (a model download).
    Stopped,
    /// A model download got nothing for minutes.
    Stalled,
    /// An answer got no further for minutes, twice.
    Stuck,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Error::Address(m) => m.as_str(),
            Error::NoKey => "Add your key for this service first.",
            Error::WrongKey => "The service didn't accept your key. Check it, or make a new one on the service's site.",
            Error::NotRunning => "The AI program on this PC isn't running. Start it, then try again.",
            Error::Unreachable => {
                "Backsight couldn't reach the online service. Check your internet connection. If it works, the service may be down for a while."
            }
            Error::NoCredit => {
                "Your account at the service has no credit left, or no billing set up, or its spending limit is reached. Add credit on the service's site."
            }
            Error::Busy => {
                "The service says it's getting too many questions, or your plan's limit for now is reached. Wait a few minutes and try again."
            }
            Error::Down => "The service is having trouble right now. Try again later, or pick another model.",
            Error::Slow => "The AI helper took too long to answer. Try again, or pick a smaller model.",
            Error::BadAnswer => "The AI helper's answer didn't make sense. Try again, or pick another model.",
            Error::TooBig => "The AI helper's answer was far too long. Try another model.",
            Error::NoModel(models) if models.is_empty() => "That model isn't there. Pick another one.",
            Error::NoModel(models) => {
                return write!(f, "That model isn't there any more. Pick another one, like {}.", models[0]);
            }
            Error::NoModels => "There's no AI model to use yet. Download one on the Shorts page first.",
            Error::NotService => {
                "Something answers at that address, but not as this AI helper. Check the address, or leave it empty."
            }
            Error::Rejected(m) => return write!(f, "The service said: {m}"),
            Error::Refused(status) => return write!(f, "The service refused the request (error {status})."),
            Error::Stopped => "Stopped.",
            Error::Stalled => {
                "The download stopped getting anywhere. Check your internet connection and try again; it goes on where it stopped."
            }
            Error::Stuck => {
                "The AI helper stopped answering partway, twice, so Backsight stopped waiting. Try again, or pick a smaller model."
            }
        };
        f.write_str(text)
    }
}

/// What a refusal with `status` and `body` means. `local`: a helper on this PC, whose own words
/// on a server error ("needs more memory") say more than "having trouble".
pub(crate) fn classify(status: u16, body: &str, local: bool) -> Error {
    let (code, message) = error_of(body);
    let all = format!("{code} {message}").to_ascii_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| all.contains(w));
    // By the error code, or a phrase only a credit refusal uses: ordinary rate-limit texts link to
    // billing pages ("Upgrade to Dev Tier … /settings/billing"), so "billing" alone means nothing.
    let lower_code = code.to_ascii_lowercase();
    let credit =
        ["insufficient_quota", "billing_error", "payment_required", "credit_balance", "spend_limit", "usage_limit"]
            .iter()
            .any(|w| lower_code.contains(w))
            || ["credit balance", "insufficient credits", "insufficient balance", "specified api usage limits"]
                .iter()
                .any(|w| message.to_ascii_lowercase().contains(w));
    let rejected = || if message.is_empty() { Error::Refused(status) } else { Error::Rejected(message.clone()) };
    match status {
        402 => Error::NoCredit,
        400 | 403 | 429 if credit => Error::NoCredit,
        401 => Error::WrongKey,
        400 if says(&["api_key_invalid", "api key not valid", "invalid api key", "invalid_api_key"]) => Error::WrongKey,
        // A blocked or leaked key, or a country the service doesn't serve: its own words say which.
        403 if message.is_empty() => Error::WrongKey,
        404 => Error::NoModel(Vec::new()),
        408 | 504 => Error::Slow,
        429 | 498 => Error::Busy,
        500..=599 if local && !message.is_empty() => rejected(),
        500..=599 => Error::Down,
        _ => rejected(),
    }
}

/// Whether a "too many requests" is a limit that waiting a few seconds won't lift (a daily quota).
fn quota(body: &str) -> bool {
    let (code, message) = error_of(body);
    format!("{code} {message}").to_ascii_lowercase().contains("quota")
}

/// The error code words and message in an error body: `{"error": "…"}` (Ollama), `{"error":
/// {"code", "type", "status", "message"}}` (OpenAI-style, Gemini, OpenRouter, the Messages API),
/// or a list of those (Gemini). The message is cut to 200 characters without control characters.
pub(crate) fn error_of(body: &str) -> (String, String) {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let v = if v.is_array() { &v[0] } else { &v };
    let e = &v["error"];
    if let Some(text) = e.as_str() {
        return (String::new(), tidy(text));
    }
    let code = ["code", "type", "status", "error_type"]
        .iter()
        .filter_map(|k| match &e[*k] {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    (code, e["message"].as_str().map(tidy).unwrap_or_default())
}

/// `text` on one line, without control characters, at most 200 characters.
fn tidy(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut cut: String = one.chars().filter(|c| !c.is_control()).take(200).collect();
    if one.chars().count() > 200 {
        cut.push('…');
    }
    cut
}

/// The status in an error a service sent with "200 OK" (OpenRouter does, with the real status as
/// `error.code`): `None` when `body` is an answer.
fn error_in_ok(body: &str) -> Option<u16> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let answer = ["choices", "content", "message", "models", "data"].iter().any(|k| v.get(k).is_some());
    if answer || v.get("error").is_none_or(|e| e.is_null()) {
        return None;
    }
    let code = v["error"]["code"].as_u64().filter(|c| (400..600).contains(c));
    Some(code.map_or(500, |c| c as u16))
}

/// What an answer being written is doing, for the live progress line.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// The question is sent (once more when `retry`: the first answer was bad or got stuck).
    Asking {
        retry: bool,
    },
    /// Ollama loads the model into memory first (fast when it is there already).
    Loading,
    Loaded {
        ms: u64,
    },
    /// "Too many requests": asking again in this many seconds.
    Waiting {
        seconds: u64,
    },
    /// The answer so far: its words, and the pieces of text it came in (about one per token).
    Writing {
        words: usize,
        chunks: usize,
    },
    /// One answer done: ms until its first words, ms in all, pieces of text.
    Answered {
        first_ms: u64,
        ms: u64,
        chunks: usize,
    },
}

/// One service, one model, ready to ask.
pub trait Helper {
    /// The raw answer to one piece of the question.
    fn ask(&self, piece: &request::Piece) -> Result<String, Error>;
    /// [`Helper::ask`], telling `heard` how the answer comes along.
    fn ask_live(&self, piece: &request::Piece, heard: &mut dyn FnMut(Heard)) -> Result<String, Error> {
        let _ = heard;
        self.ask(piece)
    }
    /// The models there, preferred ones first.
    fn models(&self) -> Result<Vec<String>, Error>;
    /// Checked picks for `ask`, best first: each piece is asked, and asked once more when its
    /// answer doesn't make sense (or was cut off).
    fn pick(&self, ask: &Ask) -> Result<Vec<Pick>, Error> {
        self.pick_some(ask).map(|(picks, _)| picks)
    }
    /// [`Helper::pick`], keeping the picks of the pieces that worked when others failed; then also
    /// the first failure. An error only when no piece worked.
    fn pick_some(&self, ask: &Ask) -> Result<(Vec<Pick>, Option<Error>), Error> {
        self.pick_some_live(ask, &mut |_, _, _| {})
    }
    /// [`Helper::pick_some`], telling `heard(piece, pieces, what)` how each answer comes along.
    /// An answer that doesn't make sense, or took too long or got stuck, is asked once more.
    fn pick_some_live(
        &self,
        ask: &Ask,
        heard: &mut dyn FnMut(usize, usize, Heard),
    ) -> Result<(Vec<Pick>, Option<Error>), Error> {
        let (mut picks, mut failed, mut worked) = (Vec::new(), None, false);
        let pieces = request::pieces(ask);
        for (i, piece) in pieces.iter().enumerate() {
            let n = pieces.len();
            let mut once = |retry| {
                heard(i, n, Heard::Asking { retry });
                self.ask_live(piece, &mut |h| heard(i, n, h)).and_then(|text| answer::parse(&text, ask))
            };
            let again = |e: &Error| matches!(e, Error::BadAnswer | Error::Slow | Error::Stuck);
            match once(false).or_else(|e| if again(&e) { once(true) } else { Err(e) }) {
                Ok(checked) => {
                    worked = true;
                    picks.extend(checked);
                }
                // Only this piece's answer was wrong: the next piece may still work.
                Err(e @ (Error::BadAnswer | Error::TooBig | Error::Refused(_) | Error::Rejected(_))) => {
                    failed.get_or_insert(e);
                }
                // A key, the network, a limit or time: every piece after it would fail the same.
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        match failed {
            Some(e) if !worked => Err(e),
            failed => Ok((answer::tidy(picks, ask.most), failed)),
        }
    }
}

/// A service at an address, with a model and maybe a key.
pub struct Service {
    pub provider: Provider,
    pub model: String,
    base: Url,
    key: Option<String>,
    client: Client,
    longest_wait: Duration,
    /// At this PC or the home network.
    local: bool,
    /// An answer that gets no further for this long is stopped (the client's own timeout, each
    /// read's, may be longer: the wait for the first words).
    stall: Duration,
    /// The wait for the first words (the client's timeout): never less than it was built with.
    wait: Duration,
    /// Ollama loads the model before each question, so the progress line can say so.
    load_first: bool,
    /// Ollama: the least text room the model is given (Test: as much as a search uses).
    num_ctx: Option<u64>,
    /// The page's status check, every few seconds: answers that went well get no log line.
    quiet: bool,
}

/// How long one `/api/show` may take (it reads only the file's header: about 0.3 s).
const SHOW_WAIT: Duration = Duration::from_secs(5);

/// Shapes read this session, by address, model and size: a model changes only with its size.
fn shapes_seen() -> &'static std::sync::Mutex<std::collections::HashMap<String, Option<fit::Shape>>> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Option<fit::Shape>>>> =
        std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// Whether `key` can be a key: visible ASCII only (it travels in an HTTP header, where a control
/// character or a space would break the request).
pub fn key_looks_right(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic())
}

/// Where a key for `provider` at `address` (its own when empty) goes: scheme, host and port.
fn key_origin(provider: &Provider, address: &str) -> Option<String> {
    let url = check_address(if address.trim().is_empty() { &provider.address } else { address }).ok()?;
    Some(format!("{}://{}:{}", url.scheme(), url.host_str()?.to_ascii_lowercase(), url.port_or_known_default()?))
}

/// What is kept in Windows' credential store for `key`, typed while `provider` was at `address`:
/// the key is bound to that address, so changing the address never sends it somewhere else.
pub fn key_to_keep(provider: &Provider, address: &str, key: &str) -> Option<String> {
    Some(format!("{}\n{}", key_origin(provider, address)?, key.trim()))
}

/// The kept key, if it was typed for the address `provider` is at now. A key kept before keys
/// were bound (no address line) belongs to the provider's own address.
pub fn key_for(provider: &Provider, address: &str, kept: Option<String>) -> Option<String> {
    let kept = kept?;
    let (bound, key) = match kept.split_once('\n') {
        Some((bound, key)) => (bound.to_owned(), key.to_owned()),
        None => (key_origin(provider, "")?, kept),
    };
    (key_origin(provider, address)? == bound).then_some(key)
}

/// Gets `provider` ready at `address` (its default when empty), with `model` and `key`, for
/// asking about a video: long timeouts (a model on a CPU is slow).
pub fn connect(provider: &Provider, model: &str, address: &str, key: Option<String>) -> Result<Service, Error> {
    let (base, key, local) = prepare(provider, address, key)?;
    let timeout = if local { LOCAL_TIMEOUT } else { ONLINE_TIMEOUT };
    let mut service = connect_with(provider, model, base, key, timeout, LONGEST_WAIT)?;
    service.load_first = provider.kind == Kind::Ollama;
    Ok(service)
}

/// [`connect`] for **Test** and the model list: short timeouts, so the page is never stuck.
pub fn connect_quick(provider: &Provider, model: &str, address: &str, key: Option<String>) -> Result<Service, Error> {
    let (base, key, local) = prepare(provider, address, key)?;
    connect_with(provider, model, base, key, if local { QUICK_LOCAL } else { QUICK_ONLINE }, QUICK_WAIT)
}

fn prepare(provider: &Provider, address: &str, key: Option<String>) -> Result<(Url, Option<String>, bool), Error> {
    // The key first: a missing one is what the page asks for, whatever the address.
    let key = key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty());
    match &key {
        None if provider.key => return Err(Error::NoKey),
        Some(k) if !key_looks_right(k) => return Err(Error::WrongKey),
        _ => {}
    }
    let base = check_address(if address.trim().is_empty() { &provider.address } else { address })?;
    // A name that looks local can be answered by anyone on shared Wi-Fi: a key goes over plain
    // http:// only to this PC.
    if key.is_some() && base.scheme() == "http" && !local::is_this_pc(&base) {
        return Err(Error::Address("A key is only sent to an https:// address, or to this PC.".into()));
    }
    let local = is_local(&base);
    Ok((base, key, local))
}

fn connect_with(
    provider: &Provider,
    model: &str,
    base: Url,
    key: Option<String>,
    timeout: Duration,
    longest_wait: Duration,
) -> Result<Service, Error> {
    let local = is_local(&base);
    let client = client(timeout, local)?;
    Ok(Service {
        provider: provider.clone(),
        model: model.to_owned(),
        base,
        key,
        client,
        longest_wait,
        local,
        stall: timeout.min(STALL),
        wait: timeout,
        load_first: false,
        quiet: false,
        num_ctx: None,
    })
}

/// A client whose every wait (for an answer to start, for each read of it) ends after `timeout`.
fn client(timeout: Duration, local: bool) -> Result<Client, Error> {
    // The same TLS setup as the updater: rustls with ring (a second install is a harmless no-op).
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = Client::builder()
        .user_agent(concat!("Backsight/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        // A redirect could lead to another host (with the key header) or to plain http.
        .redirect(reqwest::redirect::Policy::none());
    if local {
        // This PC and the home network never go through a proxy set in Windows.
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| {
        tracing::warn!("ai: no client: {e}");
        if local { Error::NotRunning } else { Error::Unreachable }
    })
}

/// Whether reading an answer stopped because it took too long.
fn timed_out(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::TimedOut
        || e.get_ref().and_then(|r| r.downcast_ref::<reqwest::Error>()).is_some_and(reqwest::Error::is_timeout)
}

/// Where a service stands, for the AI helper's status line.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Status {
    /// A helper for this PC whose program isn't in any of its usual places.
    NotInstalled,
    /// A helper on this PC or the home network that doesn't answer; `startable` when its program
    /// is on this PC, at the address it answers on.
    NotRunning {
        startable: bool,
    },
    NeedsKey,
    /// It answers, but has no model to use (on this PC: none downloaded yet).
    NoModels,
    /// It answers, with these models, preferred ones first.
    Ready {
        models: Vec<String>,
    },
    /// Anything else, in plain words with what to do. `slow`: it didn't answer in time (a helper
    /// still starting, which the page keeps waiting for).
    Problem {
        message: String,
        slow: bool,
    },
}

/// Asks `provider` at `address` (its own when empty) for its models, with `key`, and says where
/// it stands. Quick: a helper on this PC that runs answers at once.
pub fn status(provider: &Provider, address: &str, key: Option<String>) -> Status {
    let listed = prepare(provider, address, key).and_then(|(base, key, local)| {
        let timeout = if local { STATUS_LOCAL } else { QUICK_ONLINE };
        Service { quiet: true, ..connect_with(provider, "", base, key, timeout, QUICK_WAIT)? }.models()
    });
    match listed {
        Ok(models) => Status::Ready { models },
        Err(Error::NoKey) => Status::NeedsKey,
        Err(Error::NoModels) => Status::NoModels,
        Err(Error::NotRunning) => {
            let here = local::on_this_pc(provider, address);
            match local::installed(provider) {
                false if here && !provider.installed.is_empty() => Status::NotInstalled,
                installed => Status::NotRunning { startable: here && installed && local::starter(provider).is_some() },
            }
        }
        Err(e) => Status::Problem { message: e.to_string(), slow: e == Error::Slow },
    }
}

/// Whether `address` (the provider's own when empty) is this PC or the home network, where
/// checking every few seconds sends nothing online.
pub fn address_is_local(provider: &Provider, address: &str) -> bool {
    let address = if address.trim().is_empty() { provider.address.as_str() } else { address };
    check_address(address).is_ok_and(|u| is_local(&u))
}

impl Service {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.as_str().trim_end_matches('/'))
    }

    fn with_key(&self, r: RequestBuilder) -> RequestBuilder {
        match (&self.key, self.provider.kind) {
            (None, _) => r,
            (Some(k), Kind::Messages) => r.header("x-api-key", k).header("anthropic-version", &self.provider.version),
            (Some(k), _) => r.bearer_auth(k),
        }
    }

    /// Waits up to `first` for an answer to start (never less than the usual wait): a model on
    /// this PC seen to take longer to read the question gets longer.
    // shortcut: once an answer has started, a service that goes silent without keep-alives (Ollama)
    // is only stopped by this same long wait; read on a thread with recv_timeout if one is seen to.
    pub fn with_patience(mut self, first: Duration) -> Result<Self, Error> {
        self.wait = first.max(self.wait);
        self.client = client(self.wait, self.local)?;
        Ok(self)
    }

    /// Sends `r`; a successful answer goes to `read`, which gives what it read or an error the
    /// service sent with it (`(status, body)`). "Too many requests" waits as told, once, telling
    /// `heard`. Logs provider, model, sizes, status and time only.
    fn send_with<T>(
        &self,
        r: RequestBuilder,
        what: &str,
        most: usize,
        heard: &mut dyn FnMut(Heard),
        mut read: impl FnMut(Response, Instant, &mut dyn FnMut(Heard)) -> Result<Result<T, (u16, String)>, Error>,
    ) -> Result<T, Error> {
        let r = self.with_key(r);
        let mut waited = false;
        loop {
            let started = Instant::now();
            // `None` only when the request couldn't be built (a key no header can carry).
            let Some(request) = r.try_clone() else { return Err(Error::WrongKey) };
            let response = request.send().map_err(|e| self.unanswered(&e, what))?;
            let wait = retry_after(response.headers().get("retry-after").and_then(|v| v.to_str().ok()));
            // Redirects are never followed (see `connect_with`): `classify` calls them refused.
            let (status, body) = match response.status().as_u16() {
                200..=299 => match read(response, started, heard)? {
                    Ok(t) => return Ok(t),
                    Err(error) => error,
                },
                status => (status, self.whole(response, what, most, started)?),
            };
            let error = self.hide_key(classify(status, &body, self.local));
            if error == Error::Busy && !waited && status == 429 && !quota(&body) {
                waited = true;
                let wait = wait.min(self.longest_wait);
                heard(Heard::Waiting { seconds: wait.as_secs() });
                std::thread::sleep(wait);
                continue;
            }
            return Err(error);
        }
    }

    /// The whole answer `response`, at most `most` bytes.
    fn whole(&self, response: Response, what: &str, most: usize, started: Instant) -> Result<String, Error> {
        let status = response.status().as_u16();
        let mut body = Vec::new();
        response.take(most as u64 + 1).read_to_end(&mut body).map_err(|e| {
            tracing::warn!(
                "ai: {} {what}: reading the answer: {}",
                self.provider.id,
                if timed_out(&e) { "timed out" } else { "failed" }
            );
            Error::Slow
        })?;
        // The page's status check (every few seconds) and LM Studio's download progress (every
        // second): only a failure is worth a line.
        let line = format!(
            "ai: {} {} {what}: status {status}, {} bytes back, {} ms",
            self.provider.id,
            self.model,
            body.len(),
            started.elapsed().as_millis()
        );
        if status == 200 && (self.quiet || what == "download progress") {
            tracing::debug!("{line}");
        } else {
            tracing::info!("{line}");
        }
        if body.len() > most {
            return Err(Error::TooBig);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    /// Sends `r` and reads its whole answer, at most `most` bytes.
    fn send(&self, r: RequestBuilder, what: &str, most: usize) -> Result<String, Error> {
        self.send_with(r, what, most, &mut |_| {}, |response, started, _| {
            let body = self.whole(response, what, most, started)?;
            Ok(match error_in_ok(&body) {
                None => Ok(body),
                Some(status) => Err((status, body)),
            })
        })
    }

    /// Asks with `body` at `path` and reads the answer as it is written, telling `heard`. An
    /// answer that gets no further for `stall` is stopped ([`Error::Stuck`]).
    fn stream(&self, path: &str, body: &serde_json::Value, heard: &mut dyn FnMut(Heard)) -> Result<String, Error> {
        let r = self.client.post(self.url(path)).header("content-type", "application/json").body(body.to_string());
        self.send_with(r, "ask", answer::MOST_BYTES, heard, |response, started, heard| {
            self.read_stream(response, started, heard)
        })
    }

    /// [`Service::stream`]'s reading of one successful answer.
    fn read_stream(
        &self,
        response: Response,
        started: Instant,
        heard: &mut dyn FnMut(Heard),
    ) -> Result<Result<String, (u16, String)>, Error> {
        let (kind, status) = (self.provider.kind, response.status().as_u16());
        let mut reader = std::io::BufReader::new(response.take(answer::MOST_BYTES as u64 + 1));
        let (mut s, mut raw, mut line) = (stream::Streamed::default(), String::new(), Vec::new());
        let (mut first, mut last, mut chunks) = (None, Instant::now(), 0);
        while !s.ended {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    let stuck = timed_out(&e);
                    tracing::warn!(
                        "ai: {} {} ask: the answer {} after {chunks} pieces, {} ms",
                        self.provider.id,
                        self.model,
                        if stuck { "got no further" } else { "broke off" },
                        started.elapsed().as_millis()
                    );
                    // Nothing came at all: it never started answering.
                    return Err(match (stuck, first) {
                        (true, None) => Error::Slow,
                        (true, Some(_)) => Error::Stuck,
                        (false, _) => Error::Down,
                    });
                }
            }
            let text = String::from_utf8_lossy(&line);
            raw.push_str(&text);
            if raw.len() > answer::MOST_BYTES {
                return Err(Error::TooBig);
            }
            let before = s.text.len();
            if let Err(error) = stream::feed(kind, &text, &mut s) {
                return Ok(Err(error));
            }
            if s.text.len() > before {
                chunks += 1;
                first.get_or_insert(started.elapsed());
                last = Instant::now();
                heard(Heard::Writing { words: s.text.split_whitespace().count(), chunks });
            } else if last.elapsed() > if first.is_some() { self.stall } else { self.wait } {
                // Keep-alives only (pings, comments): the answer itself got no further, or never began.
                tracing::warn!("ai: {} {} ask: stuck after {chunks} pieces", self.provider.id, self.model);
                return Err(if first.is_some() { Error::Stuck } else { Error::Slow });
            }
        }
        let ms = started.elapsed().as_millis() as u64;
        let first_ms = first.map_or(ms, |f| f.as_millis() as u64);
        tracing::info!(
            "ai: {} {} ask: status {status}, {} bytes back, first words after {first_ms} ms, {chunks} pieces, {ms} ms",
            self.provider.id,
            self.model,
            raw.len(),
        );
        heard(Heard::Answered { first_ms, ms, chunks });
        if s.cut {
            return Err(Error::BadAnswer);
        }
        if !s.text.is_empty() {
            return Ok(Ok(s.text));
        }
        // Not streamed: one whole answer, or an error sent with "200 OK".
        if let Some(status) = error_in_ok(&raw) {
            return Ok(Err((status, raw)));
        }
        match kind {
            Kind::Openai => openai::text(&raw),
            Kind::Ollama => ollama::text(&raw),
            Kind::Messages => messages::text(&raw),
        }
        .map(Ok)
    }

    /// Ollama: loads the model with the question's settings (so asking doesn't load it again),
    /// at once when it is there already.
    fn load(&self, body: &serde_json::Value, heard: &mut dyn FnMut(Heard)) -> Result<(), Error> {
        if !self.load_first {
            return Ok(());
        }
        heard(Heard::Loading);
        let started = Instant::now();
        let load =
            serde_json::json!({ "model": self.model, "messages": [], "stream": false, "options": body["options"] });
        let r =
            self.client.post(self.url("/api/chat")).header("content-type", "application/json").body(load.to_string());
        self.send(r, "load", answer::MOST_BYTES)?;
        heard(Heard::Loaded { ms: started.elapsed().as_millis() as u64 });
        Ok(())
    }

    /// Ollama: makes room for at least `tokens` of text, so a short test question loads the model
    /// as a search would (same memory, comparable placement on the graphics card).
    pub fn with_num_ctx_at_least(mut self, tokens: u64) -> Self {
        self.num_ctx = Some(tokens);
        self
    }

    /// Ollama: loads the model before asking (as [`connect`] does), so a load is measured apart.
    pub fn loading_first(mut self) -> Self {
        self.load_first = self.provider.kind == Kind::Ollama;
        self
    }

    /// Ollama: each model that can chat (by its name, and by `capabilities` when Ollama tells them),
    /// preferred ones first, with its shape (`/api/show` reads only the file's header; one that is
    /// slow, gone or odd has none).
    /// Read once per session for each model and size.
    pub fn shapes(&self) -> Result<Vec<(String, Option<fit::Shape>)>, Error> {
        if self.provider.kind != Kind::Ollama {
            return Ok(Vec::new());
        }
        let quick = client(SHOW_WAIT.min(self.wait), self.local)?;
        let tags = match self.send(quick.get(self.url("/api/tags")), "models", MODELS_BYTES) {
            Err(Error::NoModel(_)) => return Err(Error::NotService),
            other => other?,
        };
        let sized = ollama::sized(&tags).ok_or(Error::NotService)?;
        let names = rank(sized.iter().map(|(n, _)| n.clone()).filter(|m| can_chat(m)).collect(), &self.provider.models);
        let seen_before =
            |k: &str| shapes_seen().lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(k).cloned();
        let mut out = Vec::new();
        for name in names {
            let size = sized.iter().find(|(n, _)| *n == name).map_or(0, |(_, s)| *s);
            let key = format!("{} {name} {size}", self.base);
            let shape = match seen_before(&key) {
                Some(shape) => shape,
                None => {
                    let logged = format!("{} version", self.base);
                    if seen_before(&logged).is_none() {
                        self.log_version(&quick);
                        shapes_seen().lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(logged, None);
                    }
                    let body = serde_json::json!({ "model": name }).to_string();
                    let r = quick.post(self.url("/api/show")).header("content-type", "application/json").body(body);
                    let shape = self.send(r, "model shape", MODELS_BYTES).ok().and_then(|b| fit::parse(&b, size));
                    if shape.is_none() {
                        tracing::info!("ai: ollama: no shape for {name}");
                    }
                    shapes_seen().lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, shape.clone());
                    shape
                }
            };
            // An embedding model (no "completion") can't answer, whatever its name.
            if shape.as_ref().is_none_or(|s| s.chat) {
                out.push((name, shape));
            }
        }
        Ok(out)
    }

    /// Logs Ollama's version (its memory use and settings change between versions).
    fn log_version(&self, quick: &Client) {
        let version = self.send(quick.get(self.url("/api/version")), "version", 4096).ok();
        let version = version.as_deref().and_then(ollama::version).unwrap_or_else(|| "unknown".into());
        tracing::info!("ai: ollama version {version}");
    }

    /// Ollama: the percent of the model in the graphics card's memory, while it is loaded.
    pub fn on_card(&self) -> Option<u8> {
        ollama::on_card(&self.loaded()?, &self.model)
    }

    /// Ollama: bytes of its loaded models in the graphics card's memory (0 when none or unknown),
    /// which aren't "in use" for the model about to be loaded.
    pub fn loaded_on_card(&self) -> u64 {
        self.loaded().as_deref().and_then(ollama::loaded_on_card).unwrap_or(0)
    }

    /// Ollama's `/api/ps`.
    fn loaded(&self) -> Option<String> {
        if self.provider.kind != Kind::Ollama {
            return None;
        }
        // Its own short wait: the patient client could hold a search for minutes behind a stuck Ollama.
        let quick = client(Duration::from_secs(5).min(self.wait), self.local).ok()?;
        self.send(quick.get(self.url("/api/ps")), "loaded models", MODELS_BYTES).ok()
    }

    /// No answer to a request: the program on this PC isn't running, or the online service can't
    /// be reached (a connect timeout too), or it took too long.
    fn unanswered(&self, e: &reqwest::Error, what: &str) -> Error {
        let (error, said) = if e.is_connect() {
            (if self.local { Error::NotRunning } else { Error::Unreachable }, "no connection")
        } else if e.is_timeout() {
            (Error::Slow, "timed out")
        } else {
            (if self.local { Error::NotRunning } else { Error::Unreachable }, "no answer")
        };
        tracing::warn!("ai: {} {what}: {said}", self.provider.id);
        error
    }

    /// `error` without the key, should the service have repeated it in its words.
    fn hide_key(&self, error: Error) -> Error {
        match (error, &self.key) {
            (Error::Rejected(m), Some(k)) if m.contains(k.as_str()) => Error::Rejected(m.replace(k.as_str(), "…")),
            (e, _) => e,
        }
    }
}

impl Helper for Service {
    fn ask(&self, piece: &request::Piece) -> Result<String, Error> {
        self.ask_live(piece, &mut |_| {})
    }

    fn ask_live(&self, piece: &request::Piece, heard: &mut dyn FnMut(Heard)) -> Result<String, Error> {
        if self.provider.kind == Kind::Ollama && ollama::cloud(&self.model) {
            return Err(Error::Address(ollama::CLOUD.into()));
        }
        let mut body = request::body(&self.provider, &self.model, piece);
        // Never less than the piece needs: Ollama would cut the question to fit.
        // shortcut: a model whose text doesn't fit the card spills (and is rated Slower) instead of
        // reading less, upgrade to splitting the video into shorter pieces sized to the card if
        // small cards are seen to spill.
        if let (Some(least), Some(ctx)) = (self.num_ctx, body["options"]["num_ctx"].as_u64()) {
            body["options"]["num_ctx"] = ctx.max(least).into();
        }
        let path = match self.provider.kind {
            Kind::Openai => "/chat/completions",
            Kind::Ollama => "/api/chat",
            Kind::Messages => "/messages",
        };
        let mut raw = self.load(&body, heard).and_then(|()| self.stream(path, &body, heard));
        // A service that refuses streaming with JSON answers (none documented; Groq's structured
        // outputs do) is asked once without it: the whole answer then comes at once.
        if let Err(Error::Rejected(m)) = &raw
            && m.to_ascii_lowercase().contains("stream")
        {
            let mut whole = body.clone();
            whole["stream"] = serde_json::Value::Bool(false);
            raw = self.stream(path, &whole, heard);
        }
        match raw {
            // A model that's gone: say which ones are there (or that the address is wrong).
            Err(Error::NoModel(_)) => Err(match self.models() {
                Ok(models) => Error::NoModel(models),
                Err(e) => e,
            }),
            other => other,
        }
    }

    fn models(&self) -> Result<Vec<String>, Error> {
        type Reader = fn(&str) -> Option<Vec<String>>;
        let (path, read): (&str, Reader) = match self.provider.kind {
            Kind::Openai => ("/models", openai::models),
            Kind::Ollama => ("/api/tags", ollama::models),
            Kind::Messages => ("/models?limit=1000", openai::models),
        };
        let body = match self.send(self.client.get(self.url(path)), "models", MODELS_BYTES) {
            // No model list there: not this kind of service.
            Err(Error::NoModel(_)) => return Err(Error::NotService),
            other => other?,
        };
        let models = read(&body).ok_or(Error::NotService)?.into_iter().filter(|m| can_chat(m)).collect();
        match rank(models, &self.provider.models) {
            none if none.is_empty() => Err(Error::NoModels),
            models => Ok(models),
        }
    }
}

/// Where `model` is in `preferred` (a name matches its tags: `qwen3` matches `qwen3:8b`).
pub fn preferred_place(model: &str, preferred: &[String]) -> Option<usize> {
    preferred.iter().position(|p| model == p || model.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with(':')))
}

/// `models` with the preferred ones first, in their order (a name matches its tags: `qwen3`
/// matches `qwen3:8b`), then the rest by name.
pub fn rank(mut models: Vec<String>, preferred: &[String]) -> Vec<String> {
    let place = |m: &str| preferred_place(m, preferred);
    models.sort_by(|a, b| match (place(a), place(b)) {
        (Some(x), Some(y)) => x.cmp(&y).then(a.cmp(b)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    });
    models.dedup();
    models
}

/// How long a `Retry-After` value asks to wait: seconds, at most a minute.
// shortcut: the HTTP-date form waits 10 s, upgrade to reading the date if a service is seen to send it.
fn retry_after(value: Option<&str>) -> Duration {
    match value.map(str::trim) {
        Some(v) => v.parse::<u64>().map_or(Duration::from_secs(10), Duration::from_secs).min(LONGEST_WAIT),
        None => Duration::from_secs(5),
    }
}

/// `address` if Backsight may use it: `https://` anywhere, `http://` only for this PC and the home
/// network (anything else would send the words and the key unencrypted). Never a key, user name,
/// `?` or `#` in it.
pub fn check_address(address: &str) -> Result<Url, Error> {
    let bad = |m: &str| Error::Address(m.to_owned());
    let url = Url::parse(address.trim())
        .map_err(|_| bad("That address doesn't look right. It starts with https://, or http:// for this PC."))?;
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(bad("Put only the address here, without a key or anything after a ? or #."));
    }
    match url.scheme() {
        "https" if url.host().is_some() => Ok(url),
        "http" if is_local(&url) => Ok(url),
        "http" => Err(bad("Use an https:// address. Plain http:// is only for this PC or your home network.")),
        _ => Err(bad("That address doesn't look right. It starts with https://, or http:// for this PC.")),
    }
}

/// Whether asking `provider` at `address` (its own when empty) with `model` keeps the words on
/// this PC or the home network: a service without a key, at a local address, and not one of
/// Ollama's cloud models. Only such a helper is asked without the user pressing Ask. An empty
/// `model` counts as local: the model list never offers cloud models.
pub fn runs_here(provider: &Provider, address: &str, model: &str) -> bool {
    let address = if address.trim().is_empty() { provider.address.as_str() } else { address };
    !provider.key
        && check_address(address).is_ok_and(|u| is_local(&u))
        && !(provider.kind == Kind::Ollama && ollama::cloud(model))
}

/// Whether `url` is this PC or the home network: loopback, private and link-local addresses,
/// `localhost`, and home-network names (`.local`, `.lan`, `.home.arpa`, or a name without dots).
pub fn is_local(url: &Url) -> bool {
    let Some(host) = url.host_str() else { return false };
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            ip.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
        Err(_) => {
            host == "localhost"
                || [".localhost", ".local", ".lan", ".home.arpa"].iter().any(|s| host.ends_with(s))
                || !host.contains('.')
        }
    }
}
