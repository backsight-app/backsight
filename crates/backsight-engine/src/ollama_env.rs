//! Ollama's memory-saving settings: two of the user's own environment variables
//! (`HKCU\Environment`), which Ollama reads when it starts. Set only when the user asks and both
//! are unset; what Backsight wrote is kept in `ollama-settings.json` in its app folder, so Undo
//! removes exactly that and never a value the user set themselves. See platform-notes.md.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, LPARAM, WPARAM};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use windows::core::{PCWSTR, w};

const KEY: PCWSTR = w!("Environment");
/// The values Backsight sets: flash attention on (needed for the smaller memory) and the model's
/// remembered text kept at 8 bits instead of 16, about half the memory.
pub const VALUES: [(&str, &str); 2] = [("OLLAMA_FLASH_ATTENTION", "1"), ("OLLAMA_KV_CACHE_TYPE", "q8_0")];

/// Where the settings stand, for the Shorts page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Saving {
    /// Neither is set: Backsight may switch them on.
    Off,
    /// Backsight set both, as kept in its own file: Undo removes them.
    On,
    /// Both are as Backsight would set them, but not by Backsight: no Undo.
    Outside,
    /// Set some other way (or unreadable): Backsight leaves them alone.
    Other,
}

/// What Backsight wrote, and what was there before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Record {
    wrote: Vec<(String, String)>,
    before: Vec<(String, Option<String>)>,
}

/// Backsight's own file of what it wrote.
#[derive(Debug, Clone, PartialEq)]
enum Kept {
    None,
    Some(Record),
    /// Unreadable: never overwritten, and nothing is undone by it.
    Damaged,
}

/// The user's environment, so the steps can be tested without the real one.
trait Env {
    /// `Ok(None)` when not set; `Err` when it can't be read (never taken as not set).
    fn get(&self, name: &str) -> Result<Option<String>, u32>;
    fn set(&mut self, name: &str, value: &str) -> Result<(), u32>;
    fn delete(&mut self, name: &str) -> Result<(), u32>;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The real `HKCU\Environment`.
struct Registry;

impl Env for Registry {
    fn get(&self, name: &str) -> Result<Option<String>, u32> {
        let name = wide(name);
        // Both string types, as written (a user's REG_EXPAND_SZ value is a value too).
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
        let mut buffer = vec![0u16; 128];
        for _ in 0..4 {
            let mut bytes = (buffer.len() * 2) as u32;
            // SAFETY: valid NUL-terminated names; `buffer` holds `bytes` bytes, which RegGetValueW
            // fills with a NUL-terminated string and sets to the bytes written (or needed).
            let err = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    KEY,
                    PCWSTR(name.as_ptr()),
                    flags,
                    None,
                    Some(buffer.as_mut_ptr().cast()),
                    Some(&mut bytes),
                )
            };
            match err {
                ERROR_SUCCESS => {
                    let len = (bytes as usize / 2).min(buffer.len());
                    return Ok(Some(String::from_utf16_lossy(&buffer[..len]).trim_end_matches('\0').to_owned()));
                }
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA => buffer.resize((bytes as usize).div_ceil(2) + 1, 0),
                e => return Err(e.0),
            }
        }
        Err(ERROR_MORE_DATA.0)
    }

    fn set(&mut self, name: &str, value: &str) -> Result<(), u32> {
        let (name, data) = (wide(name), wide(value));
        // SAFETY: live NUL-terminated UTF-16 buffers; the byte length matches `data`.
        let err = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                PCWSTR(name.as_ptr()),
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                (data.len() * 2) as u32,
            )
        };
        if err == ERROR_SUCCESS { Ok(()) } else { Err(err.0) }
    }

    fn delete(&mut self, name: &str) -> Result<(), u32> {
        let name = wide(name);
        // SAFETY: valid NUL-terminated key and value names.
        let err = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, PCWSTR(name.as_ptr())) };
        if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(err.0) }
    }
}

fn record_path() -> Option<PathBuf> {
    backsight_config::app_dir().ok().map(|d| d.join("ollama-settings.json"))
}

fn load(path: &Path) -> Kept {
    match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Kept::None,
        Err(_) => Kept::Damaged,
        Ok(b) => serde_json::from_slice(&b).map_or(Kept::Damaged, Kept::Some),
    }
}

fn values(env: &impl Env) -> Result<[Option<String>; 2], u32> {
    Ok([env.get(VALUES[0].0)?, env.get(VALUES[1].0)?])
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Where they stand, from the values now and Backsight's file.
fn state_of(values: &[Option<String>; 2], kept: &Kept) -> Saving {
    let ours = values.iter().zip(VALUES).all(|(v, (_, want))| v.as_deref().is_some_and(|v| same(v, want)));
    let wrote_these = |r: &Record| {
        r.wrote.len() == VALUES.len()
            && r.wrote.iter().all(|(n, v)| {
                VALUES.iter().position(|(name, _)| name == n).is_some_and(|i| values[i].as_deref() == Some(v.as_str()))
            })
    };
    match kept {
        Kept::Some(r) if ours && wrote_these(r) => Saving::On,
        _ if ours => Saving::Outside,
        _ if values.iter().all(Option::is_none) => Saving::Off,
        _ => Saving::Other,
    }
}

fn state(env: &impl Env, path: &Path) -> Saving {
    match values(env) {
        Ok(v) => state_of(&v, &load(path)),
        Err(e) => {
            tracing::warn!("ollama settings: can't read the environment: win32 error {e}");
            Saving::Other
        }
    }
}

const FAILED: &str = "Backsight couldn't change Ollama's settings. Try again.";

/// Switches them on, only while both are unset. The file is written first; a failed second value
/// takes the first back out, so nothing is left half done.
fn switch_on(env: &mut impl Env, path: &Path) -> Result<(), String> {
    if state(env, path) != Saving::Off {
        return Err("Ollama's settings changed meanwhile. Look again before switching them on.".into());
    }
    if load(path) == Kept::Damaged {
        return Err(FAILED.into());
    }
    let record = Record {
        wrote: VALUES.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
        before: VALUES.iter().map(|(n, _)| (n.to_string(), None)).collect(),
    };
    let bytes = serde_json::to_vec_pretty(&record).map_err(|_| FAILED.to_owned())?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    crate::highlights::write_atomic(path, &bytes).map_err(|e| {
        tracing::warn!("ollama settings: can't keep what is written: {e}");
        FAILED.to_owned()
    })?;
    let mut done = Vec::new();
    for (name, value) in VALUES {
        if let Err(e) = env.set(name, value) {
            tracing::warn!("ollama settings: writing {name} failed: win32 error {e}");
            for back in done {
                let _ = env.delete(back);
            }
            let _ = std::fs::remove_file(path);
            return Err(FAILED.into());
        }
        done.push(name);
    }
    Ok(())
}

/// Takes back what Backsight wrote (as its file says), each value only while it is still
/// Backsight's, putting back what was there before.
fn undo(env: &mut impl Env, path: &Path) -> Result<(), String> {
    let Kept::Some(record) = load(path) else {
        return Err("Backsight didn't set these, so it leaves them as they are.".into());
    };
    for (name, wrote) in &record.wrote {
        // Only the names Backsight sets: the record file is not to be trusted with any other.
        if !VALUES.iter().any(|(n, _)| n == name) {
            continue;
        }
        let now = env.get(name).map_err(|_| FAILED.to_owned())?;
        if now.as_deref() != Some(wrote.as_str()) {
            continue;
        }
        let before = record.before.iter().find(|(n, _)| n == name).and_then(|(_, v)| v.as_deref());
        match before {
            Some(v) => env.set(name, v),
            None => env.delete(name),
        }
        .map_err(|e| {
            tracing::warn!("ollama settings: undoing {name} failed: win32 error {e}");
            FAILED.to_owned()
        })?;
    }
    std::fs::remove_file(path).map_err(|e| {
        tracing::warn!("ollama settings: can't remove its record: {e}");
        FAILED.to_owned()
    })
}

/// Where the memory-saving settings stand.
pub fn saving() -> Saving {
    record_path().map_or(Saving::Other, |p| state(&Registry, &p))
}

/// Whether Ollama keeps the remembered text at 8 bits (as the setting says; it counts once Ollama
/// is started again).
// shortcut: read from the setting, not from the running Ollama (its API doesn't say), upgrade if
// Ollama reports its cache type in /api/ps.
pub fn kv_q8() -> bool {
    Registry.get(VALUES[1].0).ok().flatten().is_some_and(|v| same(&v, "q8_0"))
}

/// Switches the memory-saving settings on (`true`) or takes back what Backsight set (`false`),
/// then tells Windows, so programs started from now on see the change.
pub fn set(on: bool) -> Result<(), String> {
    let path = record_path().ok_or_else(|| FAILED.to_owned())?;
    if on { switch_on(&mut Registry, &path) } else { undo(&mut Registry, &path) }?;
    tracing::info!("ollama settings: memory saving {}", if on { "on" } else { "off" });
    broadcast();
    Ok(())
}

/// Tells running programs (Explorer, which starts the Start menu's programs) that the
/// environment changed. A window that hangs is skipped after 2 s.
fn broadcast() {
    let what = wide("Environment");
    // SAFETY: `what` is a NUL-terminated UTF-16 string alive for the whole (synchronous) call.
    let sent = unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(what.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            2000,
            None,
        )
    };
    if sent.0 == 0 {
        tracing::info!("ollama settings: a window didn't take the change at once");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Fake {
        values: BTreeMap<String, String>,
        /// Writing this name fails.
        fail: Option<&'static str>,
        unreadable: bool,
    }

    impl Env for Fake {
        fn get(&self, name: &str) -> Result<Option<String>, u32> {
            if self.unreadable {
                return Err(5);
            }
            Ok(self.values.get(name).cloned())
        }
        fn set(&mut self, name: &str, value: &str) -> Result<(), u32> {
            if self.fail == Some(name) {
                return Err(5);
            }
            self.values.insert(name.into(), value.into());
            Ok(())
        }
        fn delete(&mut self, name: &str) -> Result<(), u32> {
            self.values.remove(name);
            Ok(())
        }
    }

    fn file(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("backsight-ollama-{tag}-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn on_with_undo_only_for_backsights_own_write() {
        let path = file("own");
        let mut env = Fake::default();
        assert_eq!(state(&env, &path), Saving::Off);
        switch_on(&mut env, &path).unwrap();
        assert_eq!(state(&env, &path), Saving::On);
        assert_eq!(env.values["OLLAMA_KV_CACHE_TYPE"], "q8_0");
        assert!(switch_on(&mut env, &path).is_err(), "only while off");
        undo(&mut env, &path).unwrap();
        assert!(env.values.is_empty() && !path.exists());
        assert_eq!(state(&env, &path), Saving::Off);
    }

    #[test]
    fn a_users_own_values_are_never_taken_or_overwritten() {
        let path = file("user");
        // The user set the same values themselves: on, but not Backsight's to undo.
        let mut env = Fake::default();
        env.values.insert("OLLAMA_FLASH_ATTENTION".into(), "1".into());
        env.values.insert("OLLAMA_KV_CACHE_TYPE".into(), "Q8_0".into());
        assert_eq!(state(&env, &path), Saving::Outside);
        assert!(undo(&mut env, &path).is_err() && env.values.len() == 2);
        assert!(switch_on(&mut env, &path).is_err());
        // Their own other choice.
        env.values.insert("OLLAMA_KV_CACHE_TYPE".into(), "q4_0".into());
        assert_eq!(state(&env, &path), Saving::Other);
        assert!(switch_on(&mut env, &path).is_err() && env.values["OLLAMA_KV_CACHE_TYPE"] == "q4_0");
        // Backsight switched on, then the user changed one: Undo takes back only the other.
        let mut env = Fake::default();
        switch_on(&mut env, &path).unwrap();
        env.values.insert("OLLAMA_KV_CACHE_TYPE".into(), "q4_0".into());
        assert_eq!(state(&env, &path), Saving::Other);
        undo(&mut env, &path).unwrap();
        assert_eq!(env.values.iter().collect::<Vec<_>>(), [(&"OLLAMA_KV_CACHE_TYPE".to_owned(), &"q4_0".to_owned())]);
        // Unreadable is never "not set".
        let env = Fake { unreadable: true, ..Fake::default() };
        assert_eq!(state(&env, &path), Saving::Other);
    }

    #[test]
    fn a_failed_second_write_takes_the_first_back() {
        let path = file("half");
        let mut env = Fake { fail: Some("OLLAMA_KV_CACHE_TYPE"), ..Fake::default() };
        assert!(switch_on(&mut env, &path).is_err());
        assert!(env.values.is_empty() && !path.exists());
        assert_eq!(state(&env, &path), Saving::Off);
    }

    #[test]
    fn a_damaged_record_is_kept_and_nothing_is_undone_by_it() {
        let path = file("damaged");
        std::fs::write(&path, b"{damaged").unwrap();
        let mut env = Fake::default();
        assert!(switch_on(&mut env, &path).is_err(), "never overwritten");
        assert_eq!(std::fs::read(&path).unwrap(), b"{damaged");
        env.values.insert("OLLAMA_FLASH_ATTENTION".into(), "1".into());
        env.values.insert("OLLAMA_KV_CACHE_TYPE".into(), "q8_0".into());
        assert_eq!(state(&env, &path), Saving::Outside);
        assert!(undo(&mut env, &path).is_err() && env.values.len() == 2);
        let _ = std::fs::remove_file(&path);
    }

    /// The real registry reads a missing value as not set (and an expandable one as a value).
    #[test]
    fn the_registry_reads_a_missing_value_as_unset() {
        assert_eq!(Registry.get("BACKSIGHT_TEST_NEVER_SET_7Q"), Ok(None));
        // The user's Path is usually REG_EXPAND_SZ: read as written, not as an error.
        let path = Registry.get("Path");
        assert!(path.is_ok(), "{path:?}");
        if let Ok(Some(p)) = path {
            assert!(!p.contains('\0'), "{p:?}");
        }
    }
}
