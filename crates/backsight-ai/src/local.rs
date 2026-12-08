//! Helpers on this PC (Ollama, LM Studio): whether their own program is installed in one of its
//! usual places (`installed` in `content/ai-providers.json`), and starting it (`start`). Backsight
//! never installs one: it only starts the program the user installed.

use crate::{Provider, check_address};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// One place a helper's program usually is, and the arguments that start it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Program {
    /// With `%NAME%` for a Windows folder (`%LOCALAPPDATA%`).
    pub path: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// `path` with each `%NAME%` replaced by `var(NAME)`; `None` when one isn't set (or a `%` is
/// left open), so a missing folder never turns into a path relative to the current one.
pub fn expand(path: &str, var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let mut out = String::new();
    let mut rest = path;
    while let Some(start) = rest.find('%') {
        let end = rest[start + 1..].find('%')? + start + 1;
        out.push_str(&rest[..start]);
        out.push_str(&var(&rest[start + 1..end]).filter(|v| !v.is_empty())?);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Some(PathBuf::from(out))
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Whether `path` is a file; one `*` stands for any one folder (a version: `llmster\0.0.27-1`).
fn there(path: &std::path::Path) -> bool {
    let text = path.to_string_lossy();
    match text.split_once("\\*\\") {
        None => path.is_file(),
        Some((folder, rest)) => {
            std::fs::read_dir(folder).into_iter().flatten().flatten().any(|entry| entry.path().join(rest).is_file())
        }
    }
}

/// Whether one of the files that show `provider` is installed is there (its app, not a helper
/// tool that an uninstall leaves behind).
pub fn installed(provider: &Provider) -> bool {
    provider.installed.iter().any(|p| expand(p, &env).is_some_and(|path| there(&path)))
}

/// The first of `provider`'s ways to start that is there, with its full path.
pub fn starter(provider: &Provider) -> Option<(PathBuf, &Program)> {
    provider.start.iter().find_map(|p| expand(&p.path, &env).filter(|path| path.is_file()).map(|path| (path, p)))
}

/// Whether `address` (the provider's own when empty) is this PC itself, where its program would be.
pub fn on_this_pc(provider: &Provider, address: &str) -> bool {
    let address = if address.trim().is_empty() { provider.address.as_str() } else { address };
    check_address(address).is_ok_and(|u| is_this_pc(&u))
}

/// Whether `url` names this PC itself: `localhost` or a loopback address.
pub(crate) fn is_this_pc(url: &reqwest::Url) -> bool {
    let host = url.host_str().unwrap_or("").trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Starts `provider`'s own program, without a console window, and returns at once (it keeps
/// running after Backsight quits). The page then checks until it answers.
pub fn start(provider: &Provider) -> Result<(), String> {
    let name = provider.name.split(" (").next().unwrap_or(&provider.name).to_owned();
    let found = if installed(provider) { starter(provider) } else { None };
    let Some((path, program)) = found else {
        return Err(format!("{name} isn't installed on this PC. Get it from its site first."));
    };
    let mut command = Command::new(&path);
    command.args(&program.args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(dir) = path.parent() {
        command.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a command-line starter (LM Studio's `lms`) shows no console.
        command.creation_flags(0x0800_0000);
    }
    command.spawn().map(drop).map_err(|e| {
        tracing::warn!("ai: couldn't start {}: {e}", provider.id);
        format!("Backsight couldn't start {name}. Start it yourself from the Start menu.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_in_a_path_are_filled_in_or_it_is_none() {
        let var = |n: &str| match n {
            "LOCALAPPDATA" => Some(r"C:\Users\A\AppData\Local".to_owned()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        assert_eq!(
            expand(r"%LOCALAPPDATA%\Programs\Ollama\ollama app.exe", &var),
            Some(PathBuf::from(r"C:\Users\A\AppData\Local\Programs\Ollama\ollama app.exe"))
        );
        assert_eq!(expand(r"C:\plain.exe", &var), Some(PathBuf::from(r"C:\plain.exe")));
        assert_eq!(expand(r"%NOPE%\x.exe", &var), None);
        assert_eq!(expand(r"%EMPTY%\x.exe", &var), None, "never relative to the current folder");
        assert_eq!(expand(r"%LOCALAPPDATA\x.exe", &var), None);
    }

    #[test]
    fn only_this_pc_is_where_a_program_would_be() {
        let p = crate::provider("ollama").unwrap();
        assert!(on_this_pc(&p, ""));
        assert!(on_this_pc(&p, "http://127.0.0.1:11434"));
        assert!(on_this_pc(&p, "http://[::1]:11434"));
        assert!(!on_this_pc(&p, "http://192.168.1.20:11434"));
        assert!(!on_this_pc(&p, "http://gaming-pc:11434"));
    }

    #[test]
    fn a_helper_that_isnt_there_says_so() {
        let mut p = crate::provider("ollama").unwrap();
        p.installed = vec![r"C:\nowhere\backsight-test\ollama app.exe".into()];
        assert!(!installed(&p));
        assert!(start(&p).unwrap_err().starts_with("Ollama isn't installed"));
        // A starter left behind (LM Studio's `lms` after an uninstall) doesn't count as installed.
        let exe = std::env::current_exe().unwrap().display().to_string();
        p.start = vec![Program { path: exe, args: vec![] }];
        assert!(starter(&p).is_some() && !installed(&p));
        assert!(start(&p).is_err(), "nothing started");
    }

    #[test]
    fn one_star_stands_for_any_one_folder() {
        let exe = std::env::current_exe().unwrap();
        let (dir, name) = (exe.parent().unwrap(), exe.file_name().unwrap().to_string_lossy());
        let (up, folder) = (dir.parent().unwrap(), dir.file_name().unwrap().to_string_lossy());
        assert!(there(&up.join("*").join(name.as_ref())));
        assert!(there(&up.parent().unwrap().join(format!("*\\{folder}\\{name}"))));
        assert!(!there(&up.join("*").join("no-such-backsight-file.exe")));
        assert!(!there(std::path::Path::new(r"C:\nowhere\backsight-test\*\x.exe")));
    }
}
