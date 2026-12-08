//! Reading what yt-dlp says (ADR 0024): its video details (`-J`), its progress lines and its
//! errors, the streams to download and the file name. Pure Rust; [`crate::tools`] runs it.

use serde_json::Value;

/// yt-dlp's progress lines start with this (its `--progress-template`).
pub const PROGRESS: &str = "BSP ";
/// The template that prints them: status, bytes done, total, estimated total, speed, seconds left, format.
pub const PROGRESS_TEMPLATE: &str = "download:BSP %(progress.status)s %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s %(progress.speed)s %(progress.eta)s %(info.format_id)s";
/// Pictures are taken up to this height.
pub const MOST_HEIGHT: u64 = 1080;

/// One progress line.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub format: String,
    pub done: u64,
    /// The stream's size, or yt-dlp's estimate of it.
    pub total: Option<u64>,
    /// Bytes a second.
    pub speed: Option<f64>,
    pub seconds_left: Option<u64>,
    pub finished: bool,
}

/// A progress line, if `line` is one.
pub fn progress(line: &str) -> Option<Progress> {
    let mut f = line.strip_prefix(PROGRESS)?.split(' ');
    let status = f.next()?;
    let num = |s: Option<&str>| s.and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite() && *n >= 0.0);
    let done = num(f.next())? as u64;
    let (total, estimate) = (num(f.next()), num(f.next()));
    let speed = num(f.next());
    let seconds_left = num(f.next()).map(|n| n as u64);
    let format = f.next().unwrap_or_default().to_owned();
    Some(Progress {
        format,
        done,
        total: total.or(estimate).map(|n| n as u64),
        speed,
        seconds_left,
        finished: status == "finished",
    })
}

/// What a video is, from yt-dlp's `-J`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Info {
    pub id: String,
    pub title: String,
    /// Its tags and categories, for guessing the game.
    pub tags: Vec<String>,
    pub seconds: Option<f64>,
    /// "is_live", "is_upcoming" or "not_live", "was_live", "post_live" (or empty).
    pub live: String,
    pub link: String,
    /// The `-f` choice and the bytes it comes to (when the site says).
    pub formats: String,
    pub bytes: Option<u64>,
}

/// The video `json` (yt-dlp's `-J`) describes; `None` when it isn't one (a playlist, broken text).
pub fn info(json: &str) -> Option<Info> {
    let v: Value = serde_json::from_str(json).ok()?;
    if v.get("_type").and_then(Value::as_str).is_some_and(|t| t != "video") || v.get("formats").is_none() {
        return None;
    }
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let list =
        |k: &str| v.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned);
    let (formats, bytes) = choose(v.get("formats").and_then(Value::as_array).map_or(&[][..], Vec::as_slice));
    Some(Info {
        id: s("id"),
        title: s("title"),
        tags: list("tags").chain(list("categories")).take(100).collect(),
        seconds: v.get("duration").and_then(Value::as_f64),
        live: s("live_status"),
        link: s("webpage_url"),
        formats,
        bytes,
    })
}

/// The `-f` choice of `formats`: the best picture up to [`MOST_HEIGHT`] (H.264 first, then VP9,
/// then AV1) and the best sound (AAC first, then Opus) as two downloads, which Backsight joins;
/// else the best file with both; else yt-dlp's own best single file. With the bytes it comes to.
pub fn choose(formats: &[Value]) -> (String, Option<u64>) {
    let s = |f: &Value, k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_lowercase();
    let n = |f: &Value, k: &str| f.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let video = |f: &Value| {
        let c = s(f, "vcodec");
        if c.starts_with("avc1") || c.starts_with("h264") {
            3
        } else if c.starts_with("vp9") || c.starts_with("vp09") {
            2
        } else if c.starts_with("av01") {
            1
        } else {
            0
        }
    };
    let audio = |f: &Value| {
        let c = s(f, "acodec");
        if c.starts_with("mp4a") || c == "aac" {
            2
        } else if c == "opus" {
            1
        } else {
            0
        }
    };
    // A plain download before a playlist of pieces (m3u8, DASH manifests) of the same quality.
    let plain = |f: &Value| u8::from(matches!(s(f, "protocol").as_str(), "https" | "http"));
    let size = |f: &Value| f.get("filesize").or(f.get("filesize_approx")).and_then(Value::as_u64).filter(|&n| n > 0);
    let fits = |f: &Value| n(f, "height") as u64 <= MOST_HEIGHT;
    let id = |f: &Value| f.get("format_id").and_then(Value::as_str).map(str::to_owned);
    let rank = |f: &Value| (n(f, "height") as u64, plain(f), video(f), n(f, "fps") as u64, n(f, "tbr") as u64);
    let best_picture =
        formats.iter().filter(|f| video(f) > 0 && s(f, "acodec") == "none" && fits(f)).max_by_key(|f| rank(f));
    let best_sound = formats
        .iter()
        .filter(|f| audio(f) > 0 && s(f, "vcodec") == "none")
        .max_by_key(|f| (plain(f), audio(f), n(f, "abr") as u64, n(f, "tbr") as u64));
    if let (Some(p), Some(a)) = (best_picture, best_sound)
        && let (Some(pi), Some(ai)) = (id(p), id(a))
    {
        let bytes = size(p).zip(size(a)).map(|(x, y)| x + y);
        return (format!("{pi},{ai}"), bytes);
    }
    let both = formats.iter().filter(|f| video(f) > 0 && audio(f) > 0 && fits(f)).max_by_key(|f| rank(f));
    match both.and_then(|f| Some((id(f)?, size(f)))) {
        Some((i, bytes)) => (i, bytes),
        None => ("b".into(), None),
    }
}

/// Why a download failed, said plainly, and whether a newer yt-dlp may fix it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault {
    pub message: &'static str,
    pub outdated: bool,
}

pub const NOT_A_BOT: &str =
    "YouTube asked Backsight to sign in to prove it isn't a bot. Try again later, and switch off a VPN if you use one.";
pub const UNKNOWN: &str = "This link can't be downloaded right now. Try again later.";

/// The [`Fault`] in yt-dlp's error text (its stderr); matched on loose pieces, since the texts
/// change between versions.
pub fn fault(stderr: &str) -> Fault {
    let t = stderr.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    let plain = |message| Fault { message, outdated: false };
    // Before "not a bot": YouTube asks to "Sign in to confirm your age" too.
    if has(&["age-restricted", "age restricted", "confirm your age", "inappropriate for some users"]) {
        plain("This video is age-restricted. Backsight doesn't sign in to YouTube, so it can't download it.")
    } else if has(&["not a bot", "sign in to confirm"]) {
        Fault { message: NOT_A_BOT, outdated: true }
    } else if has(&["private video", "video is private"]) {
        plain("This video is private, so it can't be downloaded.")
    } else if has(&["members-only", "members only", "join this channel"]) {
        plain("This video is for the channel's members only, so it can't be downloaded.")
    } else if has(&["live event will begin", "premieres in", "is_upcoming", "will begin in"]) {
        plain("This video hasn't started yet. Add it again once it has ended.")
    } else if has(&["is live", "live stream", "livestream"]) {
        plain("This is a live stream. Add it again once it has ended.")
    } else if has(&["no space left", "errno 28", "disk full", "not enough space"]) {
        plain("The drive for learning videos is full. Free some space and try again.")
    } else if has(&["not available in your country", "blocked it in your country", "geo restrict", "copyright"]) {
        plain("This video isn't available here, so it can't be downloaded.")
    } else if has(&["is not a valid url", "unsupported url"]) {
        plain("That isn't a link Backsight can download from. Copy the video's address and paste it again.")
    } else if has(&["video unavailable", "video is unavailable", "does not exist", "404"]) {
        plain("This video can't be found. Check the link.")
    } else if has(&[
        "getaddrinfo failed",
        "failed to resolve",
        "timed out",
        "unable to connect",
        "connection refused",
        "connection reset",
        "network is unreachable",
        "urlopen error",
    ]) {
        plain("Backsight can't reach the video's site. Check your internet connection and try again.")
    } else if has(&[
        "requested format is not available",
        "unable to extract",
        "please report this issue",
        "http error 403",
    ]) {
        Fault { message: UNKNOWN, outdated: true }
    } else {
        plain(UNKNOWN)
    }
}

/// The [`Fault`] for a video that can't be downloaded as it is (live or not yet started).
pub fn live_fault(live: &str) -> Option<Fault> {
    match live {
        "is_live" => Some(fault("is live")),
        "is_upcoming" => Some(fault("is_upcoming")),
        _ => None,
    }
}

/// The file name a downloaded video is kept under: its title and id, safe on Windows.
pub fn file_name(title: &str, id: &str) -> String {
    let clean: String = title
        .chars()
        // Right-to-left and other invisible marks could make "exe.mp4" read as "mp4.exe".
        .filter(
            |c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'),
        )
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut clean: String = clean.chars().take(120).collect();
    clean = clean.trim_end_matches(['.', ' ']).to_owned();
    let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(40).collect();
    let stem = match (clean.is_empty(), id.is_empty()) {
        (true, true) => "Downloaded video".to_owned(),
        (true, false) => id,
        (false, true) => clean,
        (false, false) => format!("{clean} [{id}]"),
    };
    // Names Windows keeps for devices, also before a dot ("nul.x.mp4" is the device too).
    let base = stem.split('.').next().unwrap_or("").trim_end().to_lowercase();
    let reserved = ["con", "prn", "aux", "nul"].contains(&base.as_str())
        || base.chars().count() == 4 && ["com", "lpt"].iter().any(|p| base.starts_with(p));
    if reserved { format!("{stem} video.mp4") } else { format!("{stem}.mp4") }
}

/// Whether `text` looks like a web link (yt-dlp says more).
pub fn is_link(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with("https://") || t.starts_with("http://")) && t.len() > 10 && !t.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn progress_lines_are_read() {
        let p = progress("BSP downloading 3072 10248956 NA 934907.9878101872 10 140").unwrap();
        assert_eq!(
            p,
            Progress {
                format: "140".into(),
                done: 3072,
                total: Some(10_248_956),
                speed: Some(934_907.987_810_187_2),
                seconds_left: Some(10),
                finished: false
            }
        );
        let p = progress("BSP finished 10248956 10248956 NA 10872929.8 NA 140").unwrap();
        assert!(p.finished && p.seconds_left.is_none());
        let est = progress("BSP downloading 5 NA 900.5 NA NA 299").unwrap();
        assert_eq!((est.total, est.speed), (Some(900), None), "the estimate when the size isn't known");
        assert_eq!(progress("[download] 5% of 10MiB"), None);
        assert_eq!(progress("BSP downloading NA"), None);
        assert_eq!(progress("BSP downloading -5 1 1 1 1 x"), None);
    }

    fn f(id: &str, v: &str, a: &str, h: u64, proto: &str, size: u64) -> Value {
        json!({ "format_id": id, "vcodec": v, "acodec": a, "height": h, "protocol": proto, "filesize": size, "fps": 30 })
    }

    #[test]
    fn the_picture_and_sound_chosen() {
        // The real list of a YouTube video (2026-11-28), shortened.
        let yt = [
            f("140", "none", "mp4a.40.2", 0, "https", 10),
            f("251", "none", "opus", 0, "https", 9),
            f("18", "avc1.42001E", "mp4a.40.2", 360, "https", 56),
            f("243", "vp9", "none", 360, "https", 31),
            f("312", "avc1.64002A", "none", 1080, "m3u8_native", 0),
            f("299", "avc1.64002A", "none", 1080, "https", 457),
            f("303", "vp9", "none", 1080, "https", 300),
            f("401", "av01.0.12M.08", "none", 2160, "https", 900),
        ];
        assert_eq!(choose(&yt), ("299,140".into(), Some(467)), "1080p H.264 by plain download, AAC");
        let vp9_only = [f("303", "vp9", "none", 1080, "https", 1), f("251", "none", "opus", 0, "https", 1)];
        assert_eq!(choose(&vp9_only).0, "303,251");
        let higher_vp9 = [
            f("136", "avc1", "none", 720, "https", 1),
            f("303", "vp9", "none", 1080, "https", 1),
            f("140", "none", "mp4a", 0, "https", 1),
        ];
        assert_eq!(choose(&higher_vp9).0, "303,140", "the taller picture first");
        let one_file =
            [f("hls-720", "avc1", "mp4a", 720, "m3u8_native", 0), f("hls-480", "avc1", "mp4a", 480, "m3u8", 0)];
        assert_eq!(choose(&one_file), ("hls-720".into(), None), "a site without separate streams");
        let unknown = [json!({ "format_id": "0", "vcodec": null, "acodec": null })];
        assert_eq!(choose(&unknown).0, "b", "yt-dlp's own best");
        assert_eq!(choose(&[]).0, "b");
    }

    #[test]
    fn a_videos_details_are_read() {
        let j = json!({
            "id": "RvKwNAgp9sE", "title": "SWIFTPLAY BREEZE VALORANT Full Gameplay! (No Commentary)",
            "duration": 633, "live_status": "not_live", "webpage_url": "https://www.youtube.com/watch?v=RvKwNAgp9sE",
            "tags": ["valorant", "gameplay"], "categories": ["People & Blogs"],
            "formats": [f("299", "avc1", "none", 1080, "https", 4), f("140", "none", "mp4a", 0, "https", 1)],
        });
        let i = info(&j.to_string()).unwrap();
        assert_eq!(i.id, "RvKwNAgp9sE");
        assert_eq!(i.tags, ["valorant", "gameplay", "People & Blogs"]);
        assert_eq!(
            (i.seconds, i.live.as_str(), i.formats.as_str(), i.bytes),
            (Some(633.0), "not_live", "299,140", Some(5))
        );
        assert_eq!(info(&json!({ "_type": "playlist", "entries": [] }).to_string()), None);
        assert_eq!(info("not json"), None);
        assert_eq!(info("{}"), None);
    }

    #[test]
    fn errors_are_said_plainly() {
        // Real lines from yt-dlp 2026.11.23, then the texts its issues report.
        assert_eq!(
            fault("ERROR: [youtube] aaaaaaaaaaa: This video is unavailable").message,
            "This video can't be found. Check the link."
        );
        assert!(fault("ERROR: [generic] 'not a link' is not a valid URL").message.starts_with("That isn't a link"));
        assert!(
            fault("ERROR: [generic] nothing: Unable to download webpage: HTTP Error 404: Not Found")
                .message
                .contains("can't be found")
        );
        let bot = fault("ERROR: [youtube] x: Sign in to confirm you’re not a bot. Use --cookies-from-browser");
        assert_eq!(bot, Fault { message: NOT_A_BOT, outdated: true });
        // As yt-dlp really writes it to a pipe on Windows: code page 1252, read lossily.
        let cp1252 = String::from_utf8_lossy(b"ERROR: [youtube] x: Sign in to confirm you\x92re not a bot.");
        assert_eq!(fault(&cp1252), Fault { message: NOT_A_BOT, outdated: true });
        assert!(
            fault("ERROR: [youtube] x: Private video. Sign in if you've been granted access")
                .message
                .contains("private")
        );
        assert!(
            fault("ERROR: [youtube] x: Join this channel to get access to members-only content")
                .message
                .contains("members")
        );
        assert!(
            fault("ERROR: [youtube] x: Sign in to confirm your age. This video may be inappropriate for some users.")
                .message
                .contains("age-restricted")
        );
        assert!(fault("ERROR: [youtube] x: This live event will begin in 3 hours.").message.contains("hasn't started"));
        assert!(fault("ERROR: [Errno 28] No space left on device").message.contains("full"));
        assert!(
            fault("ERROR: Unable to download webpage: <urlopen error [Errno 11001] getaddrinfo failed>")
                .message
                .contains("internet")
        );
        assert!(fault("ERROR: [youtube] x: Requested format is not available").outdated);
        assert_eq!(fault("ERROR: something new"), Fault { message: UNKNOWN, outdated: false });
        assert_eq!(live_fault("is_live").unwrap().message, "This is a live stream. Add it again once it has ended.");
        assert_eq!(live_fault("was_live"), None);
    }

    #[test]
    fn file_names_are_safe_on_windows() {
        assert_eq!(file_name("Valorant: Chamber / Bind?", "hAC4lAy5L9o"), "Valorant Chamber Bind [hAC4lAy5L9o].mp4");
        assert_eq!(file_name("ends with dots...", ""), "ends with dots.mp4");
        assert_eq!(file_name("", "a/b"), "ab.mp4");
        assert_eq!(file_name("  ", "  "), "Downloaded video.mp4");
        assert_eq!(file_name("CON", ""), "CON video.mp4");
        assert_eq!(file_name(&"x".repeat(300), "id").chars().count(), 120 + " [id].mp4".len());
        assert_eq!(file_name("tab\there", "i"), "tab here [i].mp4");
        assert_eq!(file_name("nul.x", ""), "nul.x video.mp4");
        assert_eq!(file_name("COM1 .a", ""), "COM1 .a video.mp4");
        assert_eq!(file_name("clip\u{202e}4pm.exe", ""), "clip4pm.exe.mp4", "no right-to-left override");
    }

    #[test]
    fn links_are_told_from_other_text() {
        assert!(is_link(" https://www.youtube.com/watch?v=RvKwNAgp9sE "));
        assert!(!is_link("valorant gameplay"));
        assert!(!is_link("https://a b"));
        assert!(!is_link("ftp://example.com/x"));
    }
}
