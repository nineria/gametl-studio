//! The OpenRouter API key (gametl/secrets.py): the OPENROUTER_API_KEY environment variable, else the entry Python's
//! `keyring` keeps — Windows Credential Manager (target "gametl-studio", or "openrouter@gametl-studio" when another
//! user name holds the plain one). The key is
//! never written anywhere else. GAMETL_KEY_SERVICE replaces the service name (tests use their own entry).

pub const ACCOUNT: &str = "openrouter";
pub const KEY_STORE: &str = if cfg!(target_os = "macos") { "macOS Keychain" } else { "Windows Credential Manager" };

pub fn service() -> String {
    std::env::var("GAMETL_KEY_SERVICE").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "gametl-studio".into())
}

/// Strip what tends to come along with a pasted key: spaces, quotes, 'Bearer ', 'OPENROUTER_API_KEY='.
pub fn clean_key(text: &str) -> String {
    let trim = |s: &str| crate::pystr::strip(s).trim_matches(['\'', '"']).to_string();
    let mut k = crate::pystr::strip(&trim(text)).to_string();
    for prefix in ["OPENROUTER_API_KEY=", "Bearer ", "bearer "] {
        if let Some(rest) = k.strip_prefix(prefix) {
            k = crate::pystr::strip(rest).trim_matches(['\'', '"']).to_string();
        }
    }
    k.split(crate::pystr::is_space).collect()
}

pub fn env_key() -> Option<String> {
    std::env::var("OPENROUTER_API_KEY").ok().filter(|k| !k.is_empty()).map(|k| crate::pystr::strip(&k).to_string())
}

pub fn get_api_key() -> Option<String> {
    env_key().or_else(|| {
        store::get(&service(), ACCOUNT).map(|k| crate::pystr::strip(&k).to_string()).filter(|k| !k.is_empty())
    })
}

pub fn set_api_key(key: &str) -> Result<(), String> {
    store::set(&service(), ACCOUNT, crate::pystr::strip(key))
}

pub fn clear_api_key() {
    store::delete(&service(), ACCOUNT);
}

#[cfg(windows)]
mod store {
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_ENTERPRISE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn from_wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while unsafe { *p.add(n) } != 0 {
            n += 1;
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
    }

    /// (user name, password) of a generic credential.
    fn read(target: &str) -> Option<(String, String)> {
        let t = wide(target);
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        if unsafe { CredReadW(t.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) } == 0 || cred.is_null() {
            return None;
        }
        let c = unsafe { &*cred };
        let blob = unsafe { std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize) };
        // keyring writes UTF-16 (and reads UTF-8 when that fails)
        let units: Vec<u16> = blob.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
        let value = if blob.len() % 2 == 0 {
            String::from_utf16(&units).unwrap_or_else(|_| String::from_utf8_lossy(blob).into_owned())
        } else {
            String::from_utf8_lossy(blob).into_owned()
        };
        let user = unsafe { from_wide(c.UserName) };
        unsafe { CredFree(cred as *const _) };
        Some((user, value))
    }

    fn write(target: &str, user: &str, password: &str) -> Result<(), String> {
        let mut t = wide(target);
        let mut u = wide(user);
        let mut comment = wide("Stored using python-keyring");
        let mut blob: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: t.as_mut_ptr(),
            Comment: comment.as_mut_ptr(),
            LastWritten: unsafe { std::mem::zeroed() },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_ENTERPRISE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: u.as_mut_ptr(),
        };
        if unsafe { CredWriteW(&cred, 0) } == 0 {
            return Err(format!("Windows Credential Manager refused the key ({})", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    fn compound(user: &str, service: &str) -> String {
        format!("{user}@{service}")
    }

    /// keyring's WinVaultKeyring.get_password: the plain target, else "user@service".
    pub fn get(service: &str, user: &str) -> Option<String> {
        match read(service) {
            Some((u, v)) if u == user => Some(v),
            _ => read(&compound(user, service)).map(|(_, v)| v),
        }
    }

    /// set_password: an existing plain entry is kept under its compound name, then the plain one is written.
    pub fn set(service: &str, user: &str, password: &str) -> Result<(), String> {
        if let Some((u, v)) = read(service) {
            write(&compound(&u, service), &u, &v)?;
        }
        write(service, user, password)
    }

    pub fn delete(service: &str, user: &str) {
        for target in [service.to_string(), compound(user, service)] {
            if read(&target).is_some_and(|(u, _)| u == user) {
                let t = wide(&target);
                unsafe { CredDeleteW(t.as_ptr(), CRED_TYPE_GENERIC, 0) };
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod store {
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    pub fn get(service: &str, user: &str) -> Option<String> {
        get_generic_password(service, user).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    pub fn set(service: &str, user: &str, password: &str) -> Result<(), String> {
        set_generic_password(service, user, password.as_bytes())
            .map_err(|e| format!("the Keychain refused the key ({e})"))
    }

    pub fn delete(service: &str, user: &str) {
        let _ = delete_generic_password(service, user);
    }
}

#[cfg(test)]
mod tests {
    /// Only this entry of the system's key store: never the real saved key.
    #[test]
    fn a_saved_key_can_be_read_back_and_cleared() {
        let (service, account) = ("gametl-studio-test-never-written-roundtrip", "openrouter");
        super::store::delete(service, account);
        assert_eq!(super::store::get(service, account), None);
        super::store::set(service, account, "sk-or-v1-round-trip").unwrap();
        assert_eq!(super::store::get(service, account).as_deref(), Some("sk-or-v1-round-trip"));
        super::store::set(service, account, "sk-or-v1-replaced").unwrap();
        assert_eq!(super::store::get(service, account).as_deref(), Some("sk-or-v1-replaced"));
        super::store::delete(service, account);
        assert_eq!(super::store::get(service, account), None);
        super::store::delete(service, account); // deleting what isn't there is fine
    }

    #[test]
    fn pasted_keys_are_cleaned() {
        assert_eq!(super::clean_key(" 'Bearer sk-or-v1-ab c' "), "sk-or-v1-abc");
        assert_eq!(super::clean_key("OPENROUTER_API_KEY=\"sk-or-v1-x\""), "sk-or-v1-x");
    }
}
