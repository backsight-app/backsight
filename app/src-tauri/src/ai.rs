//! The Shorts page's AI helper section (ADR 0020): where the service stands (with its model list),
//! starting a helper on this PC, downloading a model through it, a test question, the key in
//! Windows Credential Manager, its sites, and **See what's sent**. Asking about a video happens
//! in the highlights search (`highlights.rs`).

use backsight_ai::{Provider, request};
use backsight_engine::credentials;
use backsight_engine::highlights::models;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Emitter};

fn provider(id: &str) -> Result<Provider, String> {
    backsight_ai::provider(id).ok_or_else(|| "Pick an AI helper first.".to_owned())
}

/// The kept key, only if it was typed for `address` (a key never follows a changed address).
fn key_for(p: &Provider, address: &str) -> Option<String> {
    if p.key { backsight_ai::key_for(p, address, credentials::get(&p.id)) } else { None }
}

/// The service, ready for a quick question (short timeouts), with the key kept for it.
fn service(id: &str, model: &str, address: &str) -> Result<backsight_ai::Service, String> {
    let p = provider(id)?;
    let key = key_for(&p, address);
    backsight_ai::connect_quick(&p, model.trim(), address, key).map_err(|e| e.to_string())
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    spawn_blocking(f).await.map_err(|_| "Backsight couldn't finish that. Try again.".to_owned())?
}

/// What the page gets: where the service stands, whether a key is kept for it (the key itself
/// never goes to the page), and whether its address is this PC or the home network (only then
/// does the page ask again every few seconds).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    #[serde(flatten)]
    status: backsight_ai::Status,
    key_saved: bool,
    local: bool,
}

/// Where the service stands, with its models when it answers.
#[tauri::command]
pub async fn ai_status(provider: String, address: String) -> Result<Shown, String> {
    blocking(move || {
        let p = self::provider(&provider)?;
        let key = key_for(&p, &address);
        let key_saved = key.is_some();
        let local = backsight_ai::address_is_local(&p, &address);
        Ok(Shown { status: backsight_ai::status(&p, &address, key), key_saved, local })
    })
    .await
}

/// Starts the helper's own program (never an installer).
#[tauri::command]
pub async fn ai_start(provider: String) -> Result<(), String> {
    blocking(move || backsight_ai::local::start(&self::provider(&provider)?)).await
}

static PULLING: AtomicBool = AtomicBool::new(false);
static STOP_PULL: AtomicBool = AtomicBool::new(false);

/// The `ai-download` event: progress, then once `finished` (with `error` if it failed).
#[derive(Clone, Serialize)]
struct Pulled {
    provider: String,
    done: u64,
    total: u64,
    finished: bool,
    error: Option<String>,
}

/// Downloads the provider's recommended model through its own download, on its own thread; the
/// page follows `ai-download`. `(async)`: off the main thread, like the other commands that start
/// work (see `main.rs`).
#[tauri::command(async)]
pub fn ai_download(app: AppHandle, provider: String, address: String) -> Result<(), String> {
    let p = self::provider(&provider)?;
    let model = p.download.as_ref().ok_or("This AI helper has nothing to download.")?.model.clone();
    let service = backsight_ai::connect_quick(&p, "", &address, None).map_err(|e| e.to_string())?;
    if PULLING.swap(true, Relaxed) {
        return Err("A download is already running.".into());
    }
    STOP_PULL.store(false, Relaxed);
    std::thread::spawn(move || {
        let (mut done, mut total, mut sent) = (0, 0, 0);
        let result = service.pull(&model, &STOP_PULL, &mut |d, t| {
            (done, total) = (d, t);
            // About every megabyte: a smooth bar, few events.
            if d.abs_diff(sent) >= 1 << 20 {
                sent = d;
                let _ = app
                    .emit("ai-download", Pulled { provider: p.id.clone(), done, total, finished: false, error: None });
            }
        });
        PULLING.store(false, Relaxed);
        let error = match result {
            Ok(()) => None,
            Err(backsight_ai::Error::Stopped) => Some(String::new()),
            Err(e) => Some(e.to_string()),
        };
        let _ = app.emit("ai-download", Pulled { provider: p.id.clone(), done, total, finished: true, error });
    });
    Ok(())
}

#[tauri::command]
pub fn ai_download_stop() {
    STOP_PULL.store(true, Relaxed);
}

/// Opens one of the service's own sites from the providers file ("key", "get" or "terms") in the
/// browser. Only those addresses: the page can't open any other.
#[tauri::command]
pub async fn ai_open_site(provider: String, site: String) -> Result<(), String> {
    let p = self::provider(&provider)?;
    let url = match site.as_str() {
        "key" => p.key_url.clone(),
        "get" => p.get_url.clone(),
        "terms" => p.terms.clone(),
        _ => String::new(),
    };
    if !url.starts_with("https://") {
        return Err("There's no page for that.".into());
    }
    blocking(move || {
        backsight_engine::system::open_path(std::path::Path::new(&url), false).map_err(|e| {
            tracing::warn!("couldn't open a site of {}: {e}", p.id);
            "Backsight couldn't open your browser.".to_owned()
        })
    })
    .await
}

/// Each model of a helper on this PC with how it fits this PC (Ollama only; others give none).
#[tauri::command]
pub async fn ai_models(provider: String, address: String) -> Result<Vec<models::ModelFit>, String> {
    blocking(move || {
        if self::provider(&provider)?.kind != backsight_ai::Kind::Ollama {
            return Ok(Vec::new());
        }
        models::fits(&service(&provider, "", &address)?).map_err(|e| e.to_string())
    })
    .await
}
/// Where Ollama's memory-saving settings stand: off, on (set by Backsight), outside or other.
/// Ollama's memory-saving settings: on, off, or `None` when set some other way.
#[tauri::command]
pub async fn ai_memory_saving() -> Result<backsight_engine::ollama_env::Saving, String> {
    blocking(|| Ok(backsight_engine::ollama_env::saving())).await
}

/// Switches Ollama's memory-saving settings on (the page asked the user first), or removes the
/// values Backsight set. Ollama itself is never closed or started here.
#[tauri::command]
pub async fn ai_set_memory_saving(on: bool) -> Result<(), String> {
    blocking(move || backsight_engine::ollama_env::set(on)).await
}

/// Asks a tiny made-up question and measures the model's speed (kept for the model list); says
/// how it went in plain words.
#[tauri::command]
pub async fn ai_test(provider: String, model: String, address: String) -> Result<String, String> {
    blocking(move || {
        let tested = models::speed_test(service(&provider, &model, &address)?).map_err(|e| e.to_string())?;
        Ok(tested.said())
    })
    .await
}

/// Keeps the key for a service in Windows Credential Manager, bound to the address it is at now.
#[tauri::command]
pub fn ai_set_key(provider: String, key: String, address: String) -> Result<(), String> {
    let p = self::provider(&provider)?;
    if !p.key {
        return Err(format!("{} needs no key.", p.name));
    }
    if !backsight_ai::key_looks_right(key.trim()) {
        return Err(backsight_ai::Error::WrongKey.to_string());
    }
    let kept = backsight_ai::key_to_keep(&p, &address, &key).ok_or_else(|| {
        backsight_ai::check_address(&address)
            .err()
            .map_or("That address doesn't look right.".to_owned(), |e| e.to_string())
    })?;
    credentials::set(&p.id, &kept)
}

/// Removes the key kept for a service.
#[tauri::command]
pub fn ai_forget_key(provider: String) -> Result<(), String> {
    credentials::forget(&self::provider(&provider)?.id)
}

/// **See what's sent**, with a made-up example video.
#[tauri::command]
pub fn ai_preview(provider: String, model: String, address: String) -> Result<String, String> {
    let p = self::provider(&provider)?;
    let model = if model.trim().is_empty() { p.models.first().cloned().unwrap_or_default() } else { model };
    // With a made-up note of what was learned, so the user sees what one looks like.
    let ask = backsight_ai::Ask { known: request::SAMPLE_NOTE.into(), ..request::sample() };
    Ok(request::preview(&p, &model, &address, &ask))
}
