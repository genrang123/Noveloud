//! Explicitly injected credential backend. Merely constructing an Endpoint or History
//! never accesses Credential Manager. The opt-in Windows test targets a unique synthetic account.
use crate::endpoint::Endpoint;
use anyhow::{Result, ensure};

/// The byte-level boundary makes Windows UTF-16LE compatibility testable without OS access.
/// `None` and deleting a missing target are successful, as in the WebApp.
pub trait CredentialBackend {
    fn read(&self, target: &str) -> Result<Option<Vec<u8>>>;
    fn write(&self, target: &str, account: &str, blob: &[u8]) -> Result<()>;
    fn delete(&self, target: &str) -> Result<()>;
}

pub fn get_secret(backend: &impl CredentialBackend, endpoint: &Endpoint) -> Result<String> {
    let Some(bytes) = backend.read(&endpoint.credential_target())? else {
        return Ok(String::new());
    };
    ensure!(
        bytes.len() % 2 == 0,
        "Stored Windows credential has invalid encoding"
    );
    let words = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect::<Vec<_>>();
    String::from_utf16(&words)
        .map_err(|_| anyhow::anyhow!("Stored Windows credential has invalid encoding"))
}
pub fn set_secret(backend: &impl CredentialBackend, endpoint: &Endpoint, key: &str) -> Result<()> {
    ensure!(!key.contains('\0'), "Key contains NUL");
    let target = endpoint.credential_target();
    if key.is_empty() {
        return backend.delete(&target);
    }
    let bytes = key
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    ensure!(
        bytes.len() <= 2560,
        "Key exceeds Windows Credential Manager maximum size"
    );
    backend.write(&target, endpoint.base_url(), &bytes)
}

#[cfg(windows)]
pub use windows::WindowsCredentialManager;
#[cfg(windows)]
mod windows {
    use super::*;
    use std::{ptr, slice};
    use windows_sys::Win32::{
        Foundation::{ERROR_NOT_FOUND, GetLastError},
        Security::Credentials::*,
    };

    /// Opt-in OS backend. Never return the credential value in an error.
    pub struct WindowsCredentialManager;
    fn wide(s: &str) -> Result<Vec<u16>> {
        ensure!(!s.contains('\0'), "Credential identifier contains NUL");
        Ok(s.encode_utf16().chain(Some(0)).collect())
    }
    fn win_error(code: u32) -> anyhow::Error {
        anyhow::anyhow!("Windows credential operation failed (error {code})")
    }
    fn storage_target(target: &str) -> Result<Vec<u16>> {
        if option_env!("NOVELOUD_DEV_DATA").is_some() {
            wide(&format!("Noveloud.Dev:{target}"))
        } else {
            wide(target)
        }
    }
    impl CredentialBackend for WindowsCredentialManager {
        fn read(&self, target: &str) -> Result<Option<Vec<u8>>> {
            let target = storage_target(target)?;
            let mut cred = ptr::null_mut();
            // SAFETY: target is NUL terminated and cred points to writable storage.
            if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) } == 0 {
                let code = unsafe { GetLastError() };
                return if code == ERROR_NOT_FOUND {
                    Ok(None)
                } else {
                    Err(win_error(code))
                };
            }
            struct Allocation(*mut CREDENTIALW);
            impl Drop for Allocation {
                fn drop(&mut self) {
                    unsafe { CredFree(self.0.cast()) };
                }
            }
            let allocation = Allocation(cred);
            // SAFETY: successful CredReadW owns a valid CREDENTIALW until CredFree.
            let c = unsafe { &*allocation.0 };
            if c.CredentialBlobSize == 0 || c.CredentialBlob.is_null() {
                return Ok(Some(Vec::new()));
            }
            // SAFETY: Windows supplies this blob with exactly CredentialBlobSize bytes.
            Ok(Some(
                unsafe { slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize) }
                    .to_vec(),
            ))
        }
        fn write(&self, target: &str, account: &str, blob: &[u8]) -> Result<()> {
            ensure!(blob.len() <= 2560, "Credential blob too large");
            let mut target = storage_target(target)?;
            let mut account = wide(account)?;
            let mut bytes = blob.to_vec();
            let cred = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                UserName: account.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                CredentialBlobSize: bytes.len() as u32,
                CredentialBlob: bytes.as_mut_ptr(),
                ..Default::default()
            };
            // SAFETY: all referenced buffers remain alive for the duration of the call.
            let ok = unsafe { CredWriteW(&cred, 0) };
            let code = if ok == 0 {
                unsafe { GetLastError() }
            } else {
                0
            };
            bytes.fill(0);
            if ok == 0 {
                return Err(win_error(code));
            }
            Ok(())
        }
        fn delete(&self, target: &str) -> Result<()> {
            let target = storage_target(target)?;
            // SAFETY: target is NUL terminated and lives for the complete call.
            if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
                let code = unsafe { GetLastError() };
                if code != ERROR_NOT_FOUND {
                    return Err(win_error(code));
                }
            }
            Ok(())
        }
    }
}
