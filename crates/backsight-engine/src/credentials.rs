//! The AI helper's keys (ADR 0020), one per service, in Windows Credential Manager: generic
//! credentials kept on this PC only (`CRED_PERSIST_LOCAL_MACHINE`, they don't roam to other PCs),
//! never in `settings.toml` and never logged. `backsight.exe --forget-keys` (a real uninstall runs
//! it) removes them all.

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree,
    CredReadW, CredWriteW,
};
use windows::core::{HSTRING, PWSTR};

/// The start mode that removes every key.
pub const FORGET_FLAG: &str = "--forget-keys";
/// Credential Manager's limit for one secret (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
const MOST_BYTES: usize = 2_560;
const NO_STORE: &str = "Windows Credential Manager didn't keep the key. Restart Backsight and try again.";

/// `Backsight/ai/<service>`; tests use names of their own.
fn prefix() -> String {
    if cfg!(test) { format!("Backsight-test-{}/ai/", std::process::id()) } else { "Backsight/ai/".into() }
}

fn not_found(e: &windows::core::Error) -> bool {
    e.code() == ERROR_NOT_FOUND.to_hresult()
}

/// Keeps `key` for `service`, replacing one kept before.
pub fn set(service: &str, key: &str) -> Result<(), String> {
    let key = key.trim();
    // A bound key is kept as "<address>\n<key>": each line on its own goes in a header.
    if !key.split('\n').all(backsight_ai::key_looks_right) || key.len() > MOST_BYTES {
        return Err("That key doesn't look right. Copy it again from the service's site.".into());
    }
    let mut target: Vec<u16> = format!("{}{service}", prefix()).encode_utf16().chain([0]).collect();
    let mut blob = key.as_bytes().to_vec();
    let cred = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // SAFETY: `cred` points at `target` (NUL-terminated) and `blob`, both alive until the call
    // returns; Windows copies them.
    let written = unsafe { CredWriteW(&cred, 0) };
    blob.fill(0);
    written.map_err(|e| {
        tracing::warn!("credentials: keeping the key for {service} failed: {}", e.code());
        NO_STORE.to_owned()
    })
}

/// The key kept for `service`, if any.
pub fn get(service: &str) -> Option<String> {
    let target = HSTRING::from(format!("{}{service}", prefix()));
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `target` is a valid NUL-terminated string; on success `cred` gets a block Windows
    // allocated, freed below.
    if let Err(e) = unsafe { CredReadW(&target, CRED_TYPE_GENERIC, None, &mut cred) } {
        if !not_found(&e) {
            tracing::warn!("credentials: reading the key for {service} failed: {}", e.code());
        }
        return None;
    }
    // SAFETY: CredReadW succeeded, so `cred` points at a CREDENTIALW whose blob holds
    // `CredentialBlobSize` bytes; the copy is made before the block is freed.
    // An empty blob may come with a null pointer, which `from_raw_parts` must never get.
    let key = unsafe {
        let c = &*cred;
        let key = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
            None
        } else {
            String::from_utf8(std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()).ok()
        };
        CredFree(cred as *const _);
        key
    };
    // One changed outside Backsight (cmdkey, Credential Manager) that no header can carry counts
    // as none, so asking never fails on it. A key is kept as "<address>\n<key>" (bound to it).
    key.filter(|k| k.split('\n').all(backsight_ai::key_looks_right))
}

/// Removes the key for `service`; nothing kept is fine.
pub fn forget(service: &str) -> Result<(), String> {
    let target = HSTRING::from(format!("{}{service}", prefix()));
    // SAFETY: `target` is a valid NUL-terminated string for the call.
    match unsafe { CredDeleteW(&target, CRED_TYPE_GENERIC, None) } {
        Err(e) if !not_found(&e) => {
            tracing::warn!("credentials: removing the key for {service} failed: {}", e.code());
            Err("Windows Credential Manager didn't remove the key. Try again, or remove it there yourself.".into())
        }
        _ => Ok(()),
    }
}

/// Removes every Backsight key. Returns how many there were.
pub fn forget_all() -> Result<usize, String> {
    let filter = HSTRING::from(format!("{}*", prefix()));
    let (mut count, mut list): (u32, *mut *mut CREDENTIALW) = (0, std::ptr::null_mut());
    // SAFETY: `filter` is a valid string; on success `list` is one block of `count` pointers that
    // Windows allocated, freed below.
    if let Err(e) = unsafe { CredEnumerateW(&filter, None, &mut count, &mut list) } {
        return if not_found(&e) { Ok(0) } else { Err(format!("Credential Manager: {}", e.code())) };
    }
    // SAFETY: `list` holds `count` valid CREDENTIALW pointers until CredFree; the names are copied first.
    let names: Vec<HSTRING> = unsafe {
        let names =
            std::slice::from_raw_parts(list, count as usize).iter().map(|c| (**c).TargetName.to_hstring()).collect();
        CredFree(list as *const _);
        names
    };
    let mut failed = 0;
    for name in &names {
        // SAFETY: `name` is a valid NUL-terminated string for the call.
        if let Err(e) = unsafe { CredDeleteW(name, CRED_TYPE_GENERIC, None) }
            && !not_found(&e)
        {
            failed += 1;
        }
    }
    if failed > 0 { Err(format!("{failed} key(s) couldn't be removed")) } else { Ok(names.len()) }
}

/// `backsight.exe --forget-keys`: removes every key; exit code 0 when none is left.
pub fn child_process() -> i32 {
    match forget_all() {
        Ok(n) => {
            println!("Removed {n} key(s).");
            0
        }
        Err(e) => {
            println!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The real Credential Manager of the user running the tests (a standard user is enough), under
    // names only this test process uses.
    #[test]
    fn keys_go_in_come_back_and_are_forgotten() {
        let _ = forget_all();
        assert_eq!(get("openai"), None);
        set("openai", "  sk-one  ").unwrap();
        set("groq", "gsk-two").unwrap();
        assert_eq!(get("openai").as_deref(), Some("sk-one"), "trimmed");
        set("openai", "sk-three").unwrap();
        assert_eq!(get("openai").as_deref(), Some("sk-three"), "replaced");
        forget("openai").unwrap();
        forget("openai").unwrap();
        assert_eq!((get("openai"), get("groq").as_deref()), (None, Some("gsk-two")));
        set("openai", "https://api.openai.com:443\nsk-bound").unwrap();
        assert_eq!(
            get("openai").as_deref(),
            Some("https://api.openai.com:443\nsk-bound"),
            "a key bound to its address"
        );
        assert!(set("openai", "a\n\nb").is_err(), "no empty line");
        forget("openai").unwrap();
        set("gemini", "g").unwrap();
        assert_eq!(forget_all(), Ok(2));
        assert_eq!((get("groq"), get("gemini")), (None, None));
        assert_eq!(forget_all(), Ok(0));
        assert!(set("x", "").is_err() && set("x", &"k".repeat(MOST_BYTES + 1)).is_err());
        for bad in ["sk-\u{7}x", "sk two", "sk-é"] {
            assert!(set("x", bad).is_err(), "{bad:?}: only visible ASCII goes in a header");
        }
        set("x", &"k".repeat(MOST_BYTES)).unwrap();
        assert_eq!(get("x").map(|k| k.len()), Some(MOST_BYTES), "the largest key fits");
        forget("x").unwrap();
    }
}
