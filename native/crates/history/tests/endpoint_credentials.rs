use anyhow::Result;
use reader_history::{
    credentials::{CredentialBackend, get_secret, set_secret},
    endpoint::Endpoint,
};
use std::{cell::RefCell, collections::HashMap};

#[derive(Default)]
struct Fake {
    values: RefCell<HashMap<String, Vec<u8>>>,
    accounts: RefCell<Vec<String>>,
}
impl CredentialBackend for Fake {
    fn read(&self, target: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.values.borrow().get(target).cloned())
    }
    fn write(&self, target: &str, account: &str, blob: &[u8]) -> Result<()> {
        self.values
            .borrow_mut()
            .insert(target.into(), blob.to_vec());
        self.accounts.borrow_mut().push(account.into());
        Ok(())
    }
    fn delete(&self, target: &str) -> Result<()> {
        self.values.borrow_mut().remove(target);
        Ok(())
    }
}

#[cfg(windows)]
#[test]
#[ignore = "Creates and removes one unique synthetic Windows credential under .invalid"]
fn isolated_windows_credential_lifecycle() -> Result<()> {
    use reader_history::credentials::WindowsCredentialManager;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let url = format!(
        "https://native-test-{}-{nonce}.invalid/v1",
        std::process::id()
    );
    let endpoint = Endpoint::parse(&url)?;
    let backend = WindowsCredentialManager;
    assert!(backend.read(&endpoint.credential_target())?.is_none());
    struct Cleanup<'a>(&'a Endpoint);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = set_secret(&WindowsCredentialManager, self.0, "");
        }
    }
    set_secret(&backend, &endpoint, "synthetic-đèn-🗻")?;
    let cleanup = Cleanup(&endpoint);
    let same = Endpoint::parse(&format!("{url}/"))?;
    assert_eq!(get_secret(&backend, &same)?, "synthetic-đèn-🗻");
    set_secret(&backend, &same, "different synthetic value")?;
    assert_eq!(
        get_secret(&backend, &endpoint)?,
        "different synthetic value"
    );
    drop(cleanup);
    assert!(backend.read(&endpoint.credential_target())?.is_none());
    Ok(())
}

#[test]
fn python_endpoint_normalization_preserves_identity() {
    for (raw, base) in [
        (
            " HTTPS://EXAMPLE.COM:443/v1/// ",
            "https://example.com:443/v1",
        ),
        ("http://127.0.0.2:8000/v1/", "http://127.0.0.2:8000/v1"),
        ("http://[::1]:80/v1/", "http://[::1]:80/v1"),
        (
            "https://Example.com/A%2fb/../v1/",
            "https://example.com/A%2fb/../v1",
        ),
        ("https://例え.jp/日本語/", "https://例え.jp/日本語"),
        ("https://example.com:", "https://example.com"),
    ] {
        let endpoint = Endpoint::parse(raw).unwrap();
        assert_eq!(endpoint.base_url(), base);
        assert_eq!(
            endpoint.completion_url(),
            format!("{base}/chat/completions")
        );
        assert_eq!(
            endpoint.credential_target(),
            format!("StoryAudiobook:{base}")
        );
    }
}
#[test]
fn endpoints_reject_credentials_queries_remote_http_and_unverified_localhost() {
    for raw in [
        "",
        "https://user:secret@example.com",
        "https://example.com?",
        "https://example.com/#x",
        "http://example.com/v1",
        "http://localhost/v1",
        "https://example.com:0",
        "https://example.com:65536",
        "https://example.com/a b",
        "file:///tmp/x",
        "https://example.com\\@other.com",
    ] {
        assert!(Endpoint::parse(raw).is_err(), "{raw}");
    }
    assert!(
        Endpoint::with_localhost_addresses(
            "http://localhost/v1",
            &["127.0.0.1".parse().unwrap(), "::1".parse().unwrap()]
        )
        .is_ok()
    );
    assert!(
        Endpoint::with_localhost_addresses(
            "http://localhost/v1",
            &["127.0.0.1".parse().unwrap(), "192.0.2.1".parse().unwrap()]
        )
        .is_err()
    );
}
#[test]
fn fake_manager_matches_webapp_target_utf16_limit_delete_and_invalid_encoding() {
    let backend = Fake::default();
    let e = Endpoint::parse("HTTPS://EXAMPLE.COM/v1/").unwrap();
    assert_eq!(get_secret(&backend, &e).unwrap(), "");
    let key = "fake-API-tiếng-Việt-🔑";
    set_secret(&backend, &e, key).unwrap();
    assert_eq!(backend.accounts.borrow()[0], "https://example.com/v1");
    assert_eq!(
        backend.values.borrow()["StoryAudiobook:https://example.com/v1"],
        key.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    );
    assert_eq!(get_secret(&backend, &e).unwrap(), key);
    let other = Endpoint::parse("https://example.com/other").unwrap();
    assert_eq!(get_secret(&backend, &other).unwrap(), "");
    assert!(set_secret(&backend, &e, "a\0b").is_err());
    set_secret(&backend, &e, &"a".repeat(1280)).unwrap();
    assert!(set_secret(&backend, &e, &"a".repeat(1281)).is_err());
    assert!(set_secret(&backend, &e, &"🔑".repeat(641)).is_err());
    set_secret(&backend, &e, "").unwrap();
    set_secret(&backend, &e, "").unwrap();
    backend
        .values
        .borrow_mut()
        .insert(e.credential_target(), vec![0]);
    assert!(get_secret(&backend, &e).is_err());
    backend
        .values
        .borrow_mut()
        .insert(e.credential_target(), vec![0, 0xd8]);
    assert!(get_secret(&backend, &e).is_err());
}
