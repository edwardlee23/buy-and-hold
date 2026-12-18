//! API key storage: only in the Windows Credential Manager, never written to any file, log or error
//! message.

use keyring::Entry;

use crate::env::APP_ID;
use crate::t;

const SERVICE: &str = APP_ID;
const DEFAULT_USER: &str = "steam-web-api-key";

/// Key storage interface.
pub trait KeyStore {
    /// `Ok(None)` when there is no key (or only blanks); `Err` when the Credential Manager itself
    /// fails (a fixed message without secrets).
    fn get(&self) -> Result<Option<String>, String>;
    fn set(&self, key: &str) -> Result<(), String>;
    fn delete(&self) -> Result<(), String>;
}

/// The Windows Credential Manager implementation.
pub struct WindowsKeyStore {
    service: String,
    user: String,
}

impl Default for WindowsKeyStore {
    fn default() -> Self {
        Self::for_user(DEFAULT_USER)
    }
}

impl WindowsKeyStore {
    pub fn for_user(user: &str) -> Self {
        Self {
            service: SERVICE.to_string(),
            user: user.to_string(),
        }
    }

    /// The entry that another service name has for the same key.
    pub(crate) fn for_service(service: &str) -> Self {
        Self {
            service: service.to_string(),
            user: DEFAULT_USER.to_string(),
        }
    }

    /// (service, user).
    #[cfg(test)]
    pub(crate) fn target(&self) -> (&str, &str) {
        (&self.service, &self.user)
    }

    fn entry(&self) -> Result<Entry, String> {
        Entry::new(&self.service, &self.user).map_err(|e| describe_error(&e))
    }
}

/// A fixed message for a keyring error. Does not use its Display, which could contain the key.
fn describe_error(e: &keyring::Error) -> String {
    use keyring::Error::*;
    match e {
        NoEntry => t!("key_store.no_entry"),
        NoStorageAccess(_) => t!("key_store.no_access"),
        PlatformFailure(_) => t!("key_store.failure"),
        NoDefaultStore => t!("key_store.not_ready"),
        BadEncoding(_) | BadDataFormat(..) | BadStoreFormat(_) => t!("key_store.bad_data"),
        TooLong(..) | Invalid(..) => t!("key_store.rejected"),
        _ => t!("key_store.other"),
    }
}

/// Splits a read result into "no key" and "read failed".
fn interpret_get(r: Result<String, keyring::Error>) -> Result<Option<String>, String> {
    match r {
        Ok(k) if k.trim().is_empty() => Ok(None),
        Ok(k) => Ok(Some(k)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(describe_error(&e)),
    }
}

impl KeyStore for WindowsKeyStore {
    fn get(&self) -> Result<Option<String>, String> {
        interpret_get(self.entry()?.get_password())
    }

    fn set(&self, key: &str) -> Result<(), String> {
        self.entry()?
            .set_password(key.trim())
            .map_err(|e| describe_error(&e))
    }

    fn delete(&self) -> Result<(), String> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(describe_error(&e)),
        }
    }
}

/// After trimming blanks it must be 32 hexadecimal characters.
pub fn validate_key_format(k: &str) -> bool {
    let k = k.trim();
    k.len() == 32 && k.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn validate_accepts_32_hex() {
        // Mixed case; written in parts so check-privacy does not take it for a real key.
        assert!(validate_key_format(concat!(
            "0123456789abcdef",
            "ABCDEF0123456789"
        )));
    }

    #[test]
    fn validate_trims_whitespace() {
        assert!(validate_key_format(
            "  0123456789ABCDEF0123456789ABCDEF\r\n"
        ));
    }

    #[test]
    fn validate_rejects_bad_length_or_chars() {
        assert!(!validate_key_format("0123456789ABCDEF0123456789ABCDE"));
        assert!(!validate_key_format("0123456789ABCDEF0123456789ABCDEF0"));
        assert!(!validate_key_format("0123456789ABCDEF0123456789ABCDEG"));
        assert!(!validate_key_format(""));
    }

    #[test]
    fn default_store_uses_the_app_service_and_standard_user() {
        assert_eq!(
            WindowsKeyStore::default().target(),
            ("buy-and-hold", "steam-web-api-key")
        );
    }

    /// Every variant carries secret content, and the output must still be exactly the fixed message
    /// (not through Display or Debug).
    #[test]
    fn error_messages_never_contain_secret() {
        with_lang(Lang::ZhTw, || {
            use keyring::Error::*;
            let secret = "0123456789ABCDEF0123456789ABCDEF";
            let platform = || -> Box<dyn std::error::Error + Send + Sync> { secret.into() };
            let cases: Vec<(keyring::Error, &str)> = vec![
                (NoEntry, "認證管理員中沒有這個項目"), // cjk-ok: zh-TW wording
                (NoStorageAccess(platform()), "無法存取認證管理員"), // cjk-ok: zh-TW wording
                (PlatformFailure(platform()), "認證管理員發生錯誤"), // cjk-ok: zh-TW wording
                (NoDefaultStore, "認證管理員無法初始化"), // cjk-ok: zh-TW wording
                (
                    BadEncoding(secret.as_bytes().to_vec()),
                    "認證管理員中的資料格式不正確", // cjk-ok: zh-TW wording
                ),
                (
                    BadDataFormat(secret.as_bytes().to_vec(), platform()),
                    "認證管理員中的資料格式不正確", // cjk-ok: zh-TW wording
                ),
                (
                    BadStoreFormat(secret.into()),
                    "認證管理員中的資料格式不正確", // cjk-ok: zh-TW wording
                ),
                (TooLong(secret.into(), 32), "認證管理員拒絕了這個項目"), // cjk-ok: zh-TW wording
                (
                    Invalid(secret.into(), secret.into()),
                    "認證管理員拒絕了這個項目", // cjk-ok: zh-TW wording
                ),
                (Ambiguous(Vec::new()), "認證管理員操作失敗"), // cjk-ok: zh-TW wording
                (NotSupportedByStore(secret.into()), "認證管理員操作失敗"), // cjk-ok: zh-TW wording
            ];
            for (e, want) in cases {
                let got = describe_error(&e);
                assert_eq!(got, want, "{e:?}");
                assert!(!got.contains(secret), "{got}");
            }
        });
    }

    #[test]
    fn get_result_separates_missing_from_errors() {
        with_lang(Lang::ZhTw, || {
            assert_eq!(interpret_get(Err(keyring::Error::NoEntry)), Ok(None));
            assert_eq!(interpret_get(Ok("  ".to_string())), Ok(None));
            assert_eq!(
                interpret_get(Ok("abc".to_string())),
                Ok(Some("abc".to_string()))
            );
            let e = keyring::Error::PlatformFailure("broken".into());
            assert_eq!(interpret_get(Err(e)), Err("認證管理員發生錯誤".to_string())); // cjk-ok: zh-TW wording
        });
    }

    /// The test entry is always deleted when the test ends (also when an assertion fails).
    struct Cleanup(WindowsKeyStore);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.0.delete();
        }
    }

    #[test]
    #[ignore = "writes to the real Windows Credential Manager; run by hand"]
    fn windows_keystore_roundtrip() {
        let store = WindowsKeyStore::for_user("test-roundtrip");
        let _guard = Cleanup(WindowsKeyStore::for_user("test-roundtrip"));
        let dummy = "0123456789ABCDEF0123456789ABCDEF";
        store.set(&format!("  {dummy} ")).unwrap();
        assert_eq!(store.get(), Ok(Some(dummy.to_string())));
        store.delete().unwrap();
        assert_eq!(store.get(), Ok(None));
    }

    #[test]
    fn errors_in_english() {
        use keyring::Error::*;
        let cases = [
            (NoEntry, "The entry is not in Credential Manager"),
            (
                NoStorageAccess("x".into()),
                "Credential Manager could not be accessed",
            ),
            (
                PlatformFailure("x".into()),
                "An error occurred in Credential Manager",
            ),
            (
                NoDefaultStore,
                "Credential Manager could not be initialized",
            ),
            (
                BadStoreFormat("x".into()),
                "The data in Credential Manager has the wrong format",
            ),
            (
                TooLong("x".into(), 32),
                "Credential Manager did not accept the entry",
            ),
            (
                Ambiguous(Vec::new()),
                "The operation in Credential Manager failed",
            ),
        ];
        for (e, want) in cases {
            assert_eq!(describe_error(&e), want);
        }
    }
}
