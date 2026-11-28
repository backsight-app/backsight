//! Downloading a model through the helper's own download: Ollama's `POST /api/pull` (a stream of
//! JSON lines with each layer's `total` and `completed` bytes), LM Studio's `POST
//! /api/v1/models/download` (a job, then its status). The model comes from their servers, never
//! through Backsight.

use crate::{Error, Kind, Service, classify};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

/// The longest progress line read from Ollama.
const LINE_BYTES: u64 = 64 * 1024;
/// How often LM Studio is asked how far its download is.
const POLL: Duration = Duration::from_secs(1);

impl Service {
    /// Downloads `model` in the helper, telling `progress(done, total)` bytes as it goes, until it
    /// is there, fails, or `stop` is set ([`Error::Stopped`]).
    pub fn pull(&self, model: &str, stop: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<(), Error> {
        let result = match self.provider.kind {
            Kind::Ollama => self.pull_ollama(model, stop, progress),
            // The only OpenAI-style service with a download in the providers file.
            Kind::Openai if self.provider.download.is_some() => self.pull_lmstudio(model, stop, progress),
            _ => Err(Error::Address("This service has nothing to download.".into())),
        };
        tracing::info!(
            "ai: {} download of {model}: {}",
            self.provider.id,
            if result.is_ok() { "done" } else { "not done" }
        );
        result
    }

    fn pull_ollama(&self, model: &str, stop: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<(), Error> {
        let r = self.client.post(self.url("/api/pull")).header("content-type", "application/json");
        let response = r.body(json!({ "model": model }).to_string()).send().map_err(|e| self.unanswered(&e, "pull"))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let mut body = String::new();
            let _ = response.take(LINE_BYTES).read_to_string(&mut body);
            return Err(classify(status, &body, self.local));
        }
        // Each layer's bytes: done and total, summed for the bar.
        let mut layers: Vec<(String, u64, u64)> = Vec::new();
        let mut reader = BufReader::new(response);
        loop {
            if stop.load(Relaxed) {
                // Dropping the answer closes the connection, which stops Ollama's download; a
                // later one goes on from where it stopped.
                return Err(Error::Stopped);
            }
            let mut line = String::new();
            match (&mut reader).take(LINE_BYTES).read_line(&mut line) {
                Ok(0) => return Err(Error::Down), // ended without "success"
                Ok(_) => {}
                Err(e) if timed_out(&e) => return Err(Error::Stalled),
                Err(_) => return Err(Error::NotRunning),
            }
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
            if let Some(e) = v["error"].as_str() {
                return Err(classify(500, &json!({ "error": e }).to_string(), true));
            }
            if v["status"] == "success" {
                return Ok(());
            }
            if let (Some(digest), Some(total)) = (v["digest"].as_str(), v["total"].as_u64()) {
                let done = v["completed"].as_u64().unwrap_or(0).min(total);
                match layers.iter_mut().find(|l| l.0 == digest) {
                    Some(l) => (l.1, l.2) = (done, total),
                    None => layers.push((digest.to_owned(), done, total)),
                }
                progress(layers.iter().map(|l| l.1).sum(), layers.iter().map(|l| l.2).sum());
            }
        }
    }
}

/// Whether reading a body failed because nothing came in time: reqwest 0.13 wraps its timeout in
/// an `io::Error` of kind `Other`, so the kind alone doesn't say.
fn timed_out(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::TimedOut
        || e.get_ref().and_then(|inner| inner.downcast_ref::<reqwest::Error>()).is_some_and(reqwest::Error::is_timeout)
}

impl Service {
    /// LM Studio's own address: the OpenAI-style one without its `/v1`.
    fn lmstudio_url(&self, path: &str) -> String {
        let base = self.base.as_str().trim_end_matches('/');
        format!("{}{path}", base.strip_suffix("/v1").unwrap_or(base))
    }

    // shortcut: LM Studio's docs name no way to cancel a download, so Stop only stops following
    // it (LM Studio may finish it); upgrade when they document one.
    fn pull_lmstudio(&self, model: &str, stop: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<(), Error> {
        let r =
            self.client.post(self.lmstudio_url("/api/v1/models/download")).header("content-type", "application/json");
        let response =
            r.body(json!({ "model": model }).to_string()).send().map_err(|e| self.unanswered(&e, "download"))?;
        let status = response.status().as_u16();
        let mut job = String::new();
        response.take(LINE_BYTES).read_to_string(&mut job).map_err(|_| Error::Slow)?;
        match status {
            200..=299 => {}
            // LM Studio's own words (a model it doesn't know, say); none: an LM Studio from before
            // its downloads could be asked for.
            404 => {
                let (_, said) = crate::error_of(&job);
                return Err(if said.is_empty() {
                    Error::Address(
                        "This LM Studio can't download models for Backsight. Update LM Studio, or download a model in it."
                            .into(),
                    )
                } else {
                    Error::Rejected(said)
                });
            }
            s => return Err(classify(s, &job, self.local)),
        }
        let mut v: Value = serde_json::from_str(&job).map_err(|_| Error::BadAnswer)?;
        let id = v["job_id"].as_str().unwrap_or_default().to_owned();
        loop {
            match v["status"].as_str() {
                Some("completed" | "already_downloaded") => return Ok(()),
                Some("failed") => return Err(Error::Rejected("LM Studio couldn't download the model.".into())),
                Some("downloading" | "paused") => {}
                _ => return Err(Error::BadAnswer),
            }
            if let (Some(done), Some(total)) = (v["downloaded_bytes"].as_u64(), v["total_size_bytes"].as_u64()) {
                progress(done.min(total), total);
            }
            // The job id goes into the address: only plain characters.
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
                return Err(Error::BadAnswer);
            }
            for _ in 0..10 {
                if stop.load(Relaxed) {
                    return Err(Error::Stopped);
                }
                std::thread::sleep(POLL / 10);
            }
            let r = self.client.get(self.lmstudio_url(&format!("/api/v1/models/download/status/{id}")));
            v = serde_json::from_str(&self.send(r, "download progress", LINE_BYTES as usize)?)
                .map_err(|_| Error::BadAnswer)?;
        }
    }
}
