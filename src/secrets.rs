//! API key storage: only in the store that the system has for it (the Windows Credential Manager; on
//! Linux the Secret Service, such as GNOME Keyring or KWallet; on macOS the Keychain), never written
//! to any file, log or error message. Without a Secret Service the key lives in memory until the app closes (see
//! app/key.rs).

use keyring::Entry;

use crate::env::APP_ID;
use crate::t;

const SERVICE: &str = APP_ID;
const DEFAULT_USER: &str = "steam-web-api-key";

/// Key storage interface.
pub trait KeyStore {
    /// `Ok(None)` when there is no key (or only blanks); `Err` when the store itself fails (a fixed
    /// message without secrets).
    fn get(&self) -> Result<Option<String>, String>;
    fn set(&self, key: &str) -> Result<(), String>;
    fn delete(&self) -> Result<(), String>;

    /// Whether the calls above may wait for the user, who is asked to unlock the store, or for a
    /// service that does not answer: the key is then read on a thread of its own.
    fn may_wait(&self) -> bool {
        false
    }

    /// After a call failed: whether that was because this computer has no such store at all.
    fn is_missing(&self) -> bool {
        false
    }
}

/// The system's own store: the Windows Credential Manager, the Secret Service on Linux, or the
/// login keychain on macOS.
pub struct SystemKeyStore {
    service: String,
    user: String,
}

impl Default for SystemKeyStore {
    fn default() -> Self {
        Self::for_user(DEFAULT_USER)
    }
}

impl SystemKeyStore {
    pub fn for_user(user: &str) -> Self {
        Self {
            service: SERVICE.to_string(),
            user: user.to_string(),
        }
    }

    /// (service, user).
    #[cfg(test)]
    pub(crate) fn target(&self) -> (&str, &str) {
        (&self.service, &self.user)
    }

    fn entry(&self) -> Result<Entry, String> {
        Entry::new(&self.service, &self.user).map_err(|e| describe_error(&e, &store_name()))
    }
}

/// What the user knows the system's store as, for the {store} in a text.
pub(crate) fn store_name() -> String {
    if cfg!(windows) {
        t!("key_store.credential_manager")
    } else if cfg!(target_os = "macos") {
        t!("key_store.keychain")
    } else {
        t!("key_store.keyring")
    }
}

/// A text that may start with the store's name, which has a small first letter in some languages
/// ("the system keyring").
pub(crate) fn sentence(text: String) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

/// The store did not answer within the time that a caller had for it.
pub(crate) fn no_answer() -> String {
    sentence(t!("key_store.no_answer", store = store_name()))
}

/// The call ended without a result, such as when there was no thread to run it on.
pub(crate) fn no_result() -> String {
    sentence(t!("key_store.other", store = store_name()))
}

/// A fixed message for a keyring error. Does not use its Display, which could contain the key.
fn describe_error(e: &keyring::Error, store: &str) -> String {
    use keyring::Error::*;
    sentence(match e {
        NoEntry => t!("key_store.no_entry", store = store),
        NoStorageAccess(_) => t!("key_store.no_access", store = store),
        PlatformFailure(_) => t!("key_store.failure", store = store),
        NoDefaultStore => t!("key_store.not_ready", store = store),
        BadEncoding(_) | BadDataFormat(..) | BadStoreFormat(_) => {
            t!("key_store.bad_data", store = store)
        }
        TooLong(..) | Invalid(..) => t!("key_store.rejected", store = store),
        _ => t!("key_store.other", store = store),
    })
}

/// Splits a read result into "no key" and "read failed".
fn interpret_get(r: Result<String, keyring::Error>) -> Result<Option<String>, String> {
    match r {
        Ok(k) if k.trim().is_empty() => Ok(None),
        Ok(k) => Ok(Some(k)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(describe_error(&e, &store_name())),
    }
}

impl KeyStore for SystemKeyStore {
    fn get(&self) -> Result<Option<String>, String> {
        interpret_get(self.entry()?.get_password())
    }

    fn set(&self, key: &str) -> Result<(), String> {
        self.entry()?
            .set_password(key.trim())
            .map_err(|e| describe_error(&e, &store_name()))
    }

    fn delete(&self) -> Result<(), String> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(describe_error(&e, &store_name())),
        }
    }

    /// macOS asks when the login keychain is locked, and when the program is not the one that saved
    /// the key, which an update can be, as its ad-hoc signature is another one.
    fn may_wait(&self) -> bool {
        cfg!(not(windows))
    }

    /// keyring looks for the Secret Service once, at the first call, so this asks nothing again.
    /// Windows always has its store: when it does not start there, that is an error like any other.
    /// On macOS keyring always has a store, and a keychain that is missing is such an error too.
    fn is_missing(&self) -> bool {
        cfg!(not(windows))
            && matches!(
                Entry::new(&self.service, &self.user),
                Err(keyring::Error::NoDefaultStore)
            )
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
            SystemKeyStore::default().target(),
            ("buy-and-hold", "steam-web-api-key")
        );
    }

    /// The Credential Manager answers at once and is always there; the Keychain is there, but may
    /// ask.
    #[test]
    fn only_the_secret_service_may_be_missing() {
        let store = SystemKeyStore::for_user("test-unused");
        assert_eq!(store.may_wait(), !cfg!(windows));
        if cfg!(any(windows, target_os = "macos")) {
            assert!(!store.is_missing());
        }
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
                let got = describe_error(&e, &t!("key_store.credential_manager"));
                assert_eq!(got, want, "{e:?}");
                assert!(!got.contains(secret), "{got}");
                for store in [t!("key_store.keyring"), t!("key_store.keychain")] {
                    let got = describe_error(&e, &store);
                    assert!(got.contains(&store) && !got.contains(secret), "{got}");
                }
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
            let want = if cfg!(windows) {
                "認證管理員發生錯誤" // cjk-ok: zh-TW wording
            } else if cfg!(target_os = "macos") {
                "鑰匙圈發生錯誤" // cjk-ok: zh-TW wording
            } else {
                "系統鑰匙圈發生錯誤" // cjk-ok: zh-TW wording
            };
            assert_eq!(interpret_get(Err(e)), Err(want.to_string()));
        });
    }

    /// The test entry is always deleted when the test ends (also when an assertion fails).
    struct Cleanup(SystemKeyStore);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.0.delete();
        }
    }

    #[test]
    #[ignore = "writes to the real store of this computer; run by hand"]
    fn system_keystore_roundtrip() {
        let store = SystemKeyStore::for_user("test-roundtrip");
        let _guard = Cleanup(SystemKeyStore::for_user("test-roundtrip"));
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
            assert_eq!(describe_error(&e, "Credential Manager"), want);
        }
    }

    /// The name is in the middle of a text or at its start.
    #[test]
    fn errors_name_the_system_keyring() {
        use keyring::Error::*;
        let store = t!("key_store.keyring");
        assert_eq!(
            describe_error(&NoEntry, &store),
            "The entry is not in the system keyring"
        );
        assert_eq!(
            describe_error(&NoStorageAccess("x".into()), &store),
            "The system keyring could not be accessed"
        );
        assert_eq!(sentence(String::new()), "");
    }

    #[test]
    fn a_store_without_an_answer_is_named() {
        let store = if cfg!(windows) {
            "Credential Manager"
        } else if cfg!(target_os = "macos") {
            "Keychain"
        } else {
            "system keyring"
        };
        assert!(no_answer().ends_with(&format!("{store} did not answer in time")));
        assert!(no_result().ends_with(&format!("{store} failed")));
    }
}
