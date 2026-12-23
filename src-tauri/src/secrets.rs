use serde::Serialize;
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_FLAGS,
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
        },
    },
};

const TARGET_NAME: &str = "ZFlow/GroqApiKey";
const USER_NAME: &str = "zflow";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GroqKeyStatus {
    pub configured: bool,
    pub masked: String,
}

impl GroqKeyStatus {
    pub fn from_key(key: Option<&str>) -> Self {
        match key.map(str::trim).filter(|s| !s.is_empty()) {
            Some(k) => Self {
                configured: is_valid_groq_key(k),
                masked: mask_key(k),
            },
            None => Self {
                configured: false,
                masked: String::new(),
            },
        }
    }
}

pub fn mask_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••".to_owned();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}••••{suffix}")
}

pub fn is_valid_groq_key(key: &str) -> bool {
    let trimmed = key.trim();
    trimmed.len() >= 20
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn strip_plaintext_key(value: &mut serde_json::Value) -> Option<String> {
    let cfg = value.get_mut("cfg")?.as_object_mut()?;
    let raw = cfg.remove("groqKey")?;
    let trimmed = raw.as_str()?.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn load_groq_key() -> Result<Option<String>, String> {
    let target = wide_nul(TARGET_NAME);
    let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
    let result = unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut ptr) };
    match result {
        Ok(()) => {
            if ptr.is_null() {
                return Ok(None);
            }
            let key = unsafe {
                let cred = &*ptr;
                if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                    None
                } else {
                    let bytes = std::slice::from_raw_parts(
                        cred.CredentialBlob,
                        cred.CredentialBlobSize as usize,
                    );
                    let text = String::from_utf8(bytes.to_vec())
                        .map_err(|e| format!("Stored Groq key is corrupted: {e}"))?;
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_owned())
                    }
                }
            };
            unsafe { CredFree(ptr.cast()) };
            Ok(key)
        }
        Err(err) if err.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
        Err(err) => Err(format!("Could not read Groq key from Windows Credential Manager: {err}")),
    }
}

pub fn save_groq_key(key: &str) -> Result<(), String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return delete_groq_key();
    }
    let mut target = wide_nul(TARGET_NAME);
    let mut user = wide_nul(USER_NAME);
    let mut blob = trimmed.as_bytes().to_vec();
    let cred = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        Comment: PWSTR::null(),
        LastWritten: Default::default(),
        CredentialBlobSize: u32::try_from(blob.len())
            .map_err(|_| "Groq API key is too long".to_owned())?,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: PWSTR::null(),
        UserName: PWSTR(user.as_mut_ptr()),
    };
    unsafe { CredWriteW(&cred, 0) }
        .map_err(|e| format!("Could not save Groq key to Windows Credential Manager: {e}"))
}

pub fn delete_groq_key() -> Result<(), String> {
    let target = wide_nul(TARGET_NAME);
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(()),
        Err(err) if err.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
        Err(err) => Err(format!(
            "Could not delete Groq key from Windows Credential Manager: {err}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_keys_safely_including_utf8() {
        assert_eq!(mask_key(""), "");
        assert_eq!(mask_key("   "), "");
        assert_eq!(mask_key("short"), "••••");
        assert_eq!(mask_key("12345678"), "••••");
        assert_eq!(mask_key("gsk_abcdefghijklmnop"), "gsk_••••mnop");
        assert_eq!(mask_key("αβγδεζηθικλ"), "αβγδ••••θικλ");
    }

    #[test]
    fn validates_groq_key_format() {
        assert!(!is_valid_groq_key(""));
        assert!(!is_valid_groq_key("gsk_short"));
        assert!(!is_valid_groq_key("gsk_contains spaces here 12345"));
        assert!(is_valid_groq_key("gsk_1234567890abcdef1234"));
        assert!(is_valid_groq_key("  gsk-1234567890_abcdef1234  "));
    }

    #[test]
    fn strips_plaintext_key_from_settings_json() {
        let mut value = json!({
            "cfg": {
                "engine": "groq",
                "groqKey": "  gsk_secret_1234567890123456  "
            },
            "hist": []
        });
        let extracted = strip_plaintext_key(&mut value);
        assert_eq!(extracted.as_deref(), Some("gsk_secret_1234567890123456"));
        assert!(value["cfg"].get("groqKey").is_none());
        assert_eq!(value["cfg"]["engine"], "groq");
    }

    #[test]
    fn strips_empty_plaintext_key_returning_none() {
        let mut value = json!({ "cfg": { "groqKey": "   " } });
        assert_eq!(strip_plaintext_key(&mut value), None);
        assert!(value["cfg"].get("groqKey").is_none());
    }
}
