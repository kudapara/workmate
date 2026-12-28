//! API key storage between launches.
//!
//! On macOS the app is ad-hoc signed, so every rebuild has a new code signature. The login
//! Keychain then treats the new build as a different application and asks for the login password
//! again, twice (once for the item's ACL and once for its partition list). To stop asking, macOS
//! builds keep the key in an owner-only file in Workmate's data folder, encrypted with
//! AES-256-GCM under a key derived from this Mac's hardware UUID. Other platforms keep using the
//! OS credential store through Rune.
//!
//! An API key left in the macOS Keychain by an older build is migrated on first read: it is read
//! once, saved encrypted, and the old Keychain item is removed. After that no Keychain prompt
//! appears.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use workmate_core::paths;

/// The service name older builds stored keys under in the OS credential store.
const LEGACY_KEYCHAIN_SERVICE: &str = "dev.workmate.api-key";

type KeyCache = HashMap<(PathBuf, String), Option<String>>;

fn cache() -> MutexGuard<'static, KeyCache> {
    static CACHE: OnceLock<Mutex<KeyCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Provider names are lowercase everywhere (the settings screen, `start_agent` and `child_config`),
/// and the account older builds used in the Keychain was lowercase too. Normalizing keeps the
/// file name and its encryption context stable even if settings.json has odd casing or spaces.
fn normalize(provider: &str) -> String {
    provider.trim().to_lowercase()
}

/// Where this provider's key file lives, inside the owner-only credentials folder.
fn key_path(provider: &str) -> Option<PathBuf> {
    if provider.is_empty() {
        return None;
    }
    let name: String = provider
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' })
        .collect();
    Some(paths::data_dir().join("credentials").join(format!("{name}.key")))
}

/// A short description of where keys are kept, for the Setup tab.
pub fn storage_place() -> &'static str {
    if cfg!(target_os = "macos") { "Workmate's encrypted credentials file" } else { "the system keychain" }
}

fn legacy_read(provider: &str) -> Option<String> {
    let store = rune::credentials::Credentials::system();
    let credential = store.read_account(LEGACY_KEYCHAIN_SERVICE, provider).ok()??;
    String::from_utf8(credential.secret().to_vec()).ok().filter(|k| !k.trim().is_empty())
}

fn legacy_delete(provider: &str) {
    let store = rune::credentials::Credentials::system();
    let _ = store.delete_account(LEGACY_KEYCHAIN_SERVICE, provider);
}

#[cfg(not(target_os = "macos"))]
fn legacy_write(provider: &str, key: &str) -> Result<(), String> {
    let store = rune::credentials::Credentials::system();
    store.write_account(LEGACY_KEYCHAIN_SERVICE, provider, key.as_bytes()).map_err(|e| e.to_string())
}

/// Reads the stored API key for `provider`, if there is one.
///
/// The answer is cached for the life of the process, including a miss, so one launch never asks
/// the Keychain (or the user) for the same key twice. Saving or removing a key updates the cache.
pub fn stored_key(provider: &str) -> Option<String> {
    let provider = normalize(provider);
    let path = key_path(&provider)?;
    let cache_key = (path.clone(), provider.clone());
    let mut cache = cache();
    if let Some(found) = cache.get(&cache_key) {
        return found.clone();
    }
    let found = read_stored(&path, &provider);
    cache.insert(cache_key, found.clone());
    found
}

#[cfg(target_os = "macos")]
fn read_stored(path: &Path, provider: &str) -> Option<String> {
    if let Some(key) = file::read(path, provider) {
        return Some(key);
    }
    // Older builds kept the key in the login Keychain. Read it once, move it to the encrypted
    // file, and drop the Keychain copy so it is never asked for again. If the file cannot be
    // written the Keychain copy stays, or the key would be gone at the next launch.
    let key = legacy_read(provider)?;
    match file::write(path, provider, &key) {
        Ok(()) => legacy_delete(provider),
        Err(e) => eprintln!("workmate: could not save the API key in the credentials file, leaving it in the Keychain: {e}"),
    }
    Some(key)
}

#[cfg(not(target_os = "macos"))]
fn read_stored(_path: &Path, provider: &str) -> Option<String> {
    legacy_read(provider)
}

/// Stores the API key for `provider`, or removes it when `key` is empty.
pub fn store_key(provider: &str, key: &str) -> Result<(), String> {
    let provider = normalize(provider);
    let path = key_path(&provider).ok_or("Choose an AI provider first.")?;
    let key = key.trim();
    let result = store_at(&path, &provider, key);
    if result.is_ok() {
        cache().insert((path, provider), if key.is_empty() { None } else { Some(key.to_owned()) });
    }
    result
}

#[cfg(target_os = "macos")]
fn store_at(path: &Path, provider: &str, key: &str) -> Result<(), String> {
    let result = if key.is_empty() { file::remove(path) } else { file::write(path, provider, key) };
    if result.is_ok() {
        // The encrypted file is the only copy: remove the old Keychain item so it can never
        // prompt again and the secret does not linger in two places.
        legacy_delete(provider);
    }
    result
}

#[cfg(not(target_os = "macos"))]
fn store_at(_path: &Path, provider: &str, key: &str) -> Result<(), String> {
    if key.is_empty() {
        let store = rune::credentials::Credentials::system();
        store.delete_account(LEGACY_KEYCHAIN_SERVICE, provider).map(|_| ()).map_err(|e| e.to_string())
    } else {
        legacy_write(provider, key)
    }
}

#[cfg(any(target_os = "macos", test))]
mod file {
    use super::*;

    use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
    use ring::rand::{SecureRandom, SystemRandom};

    const MAGIC: &[u8; 4] = b"WMC1";
    const NONCE_LEN: usize = 12;
    const TAG_LEN: usize = 16;

    /// Derives the encryption key from this Mac's hardware UUID, so the file cannot be decrypted
    /// by copying it to another Mac. On other platforms only tests use the file store, with an
    /// explicit key.
    #[cfg(target_os = "macos")]
    fn derive_key() -> Option<[u8; 32]> {
        #[repr(C)]
        struct Timespec {
            tv_sec: i64,
            tv_nsec: i64,
        }
        unsafe extern "C" {
            fn gethostuuid(id: *mut u8, wait: *const Timespec) -> i32;
        }
        let mut uuid = [0u8; 16];
        let wait = Timespec { tv_sec: 5, tv_nsec: 0 };
        // SAFETY: `uuid` is 16 writable bytes and `wait` is a valid timespec.
        let rc = unsafe { gethostuuid(uuid.as_mut_ptr(), &wait) };
        if rc != 0 || uuid.iter().all(|&b| b == 0) {
            return None;
        }
        use ring::hkdf;
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"dev.workmate.credentials.v1");
        let prk = salt.extract(&uuid);
        struct KeyLen;
        impl hkdf::KeyType for KeyLen {
            fn len(&self) -> usize {
                32
            }
        }
        let okm = prk.expand(&[b"api-key"], KeyLen).ok()?;
        let mut key = [0u8; 32];
        okm.fill(&mut key).ok()?;
        Some(key)
    }

    pub fn read(path: &Path, provider: &str) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            let key = derive_key()?;
            return read_with(path, provider, &key);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (path, provider);
            None
        }
    }

    pub fn write(path: &Path, provider: &str, secret: &str) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            let key = derive_key().ok_or("this Mac did not provide a hardware identifier")?;
            return write_with(path, provider, secret, &key);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (path, provider, secret);
            Err("the encrypted file store is only used on macOS".to_owned())
        }
    }

    pub fn remove(path: &Path) -> Result<(), String> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("could not remove {}: {e}", path.display())),
        }
    }

    fn seal(key: &[u8; 32], provider: &str, plaintext: &str) -> Result<Vec<u8>, String> {
        let unbound = UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| "could not initialize encryption".to_owned())?;
        let sealing = LessSafeKey::new(unbound);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce_bytes).map_err(|_| "could not generate a nonce".to_owned())?;
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let mut in_out = plaintext.as_bytes().to_vec();
        sealing
            .seal_in_place_append_tag(nonce, Aad::from(provider.as_bytes()), &mut in_out)
            .map_err(|_| "could not encrypt the API key".to_owned())?;
        let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + in_out.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&in_out);
        Ok(out)
    }

    fn open(key: &[u8; 32], provider: &str, data: &[u8]) -> Option<String> {
        if data.len() < MAGIC.len() + NONCE_LEN + TAG_LEN || &data[..MAGIC.len()] != MAGIC {
            return None;
        }
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(&data[MAGIC.len()..MAGIC.len() + NONCE_LEN]);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let unbound = UnboundKey::new(&aead::AES_256_GCM, key).ok()?;
        let opening = LessSafeKey::new(unbound);
        let mut in_out = data[MAGIC.len() + NONCE_LEN..].to_vec();
        let plain = opening.open_in_place(nonce, Aad::from(provider.as_bytes()), &mut in_out).ok()?;
        String::from_utf8(plain.to_vec()).ok().filter(|k| !k.trim().is_empty())
    }

    fn read_with(path: &Path, provider: &str, key: &[u8; 32]) -> Option<String> {
        let data = std::fs::read(path).ok()?;
        open(key, provider, &data)
    }

    fn write_with(path: &Path, provider: &str, secret: &str, key: &[u8; 32]) -> Result<(), String> {
        let bytes = seal(key, provider, secret)?;
        let dir = path.parent().ok_or("the credential store has no folder")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).map_err(|e| format!("could not create {}: {e}", tmp.display()))?;
        use std::io::Write;
        file.write_all(&bytes).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
        file.sync_all().map_err(|e| format!("could not save {}: {e}", tmp.display()))?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("could not replace {}: {e}", path.display())
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn temp_dir(name: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("workmate-credentials-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        #[test]
        fn encrypted_file_round_trips_and_hides_the_key() {
            let dir = temp_dir("roundtrip");
            let path = dir.join("credentials").join("openrouter.key");
            let key = [7u8; 32];
            write_with(&path, "openrouter", "sk-or-secret-123", &key).unwrap();
            let stored = std::fs::read(&path).unwrap();
            assert!(stored.starts_with(MAGIC));
            assert!(!stored.windows(16).any(|w| w == b"sk-or-secret-123"), "the key is not stored in plaintext");
            assert_eq!(read_with(&path, "openrouter", &key).as_deref(), Some("sk-or-secret-123"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "the key file is readable only by its owner");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_key_is_bound_to_its_provider_and_rejects_tampering() {
            let dir = temp_dir("bound");
            let path = dir.join("credentials").join("openrouter.key");
            let key = [9u8; 32];
            write_with(&path, "openrouter", "sk-or-secret-123", &key).unwrap();
            assert_eq!(read_with(&path, "anthropic", &key), None, "a key cannot be read as another provider's");
            assert_eq!(read_with(&path, "openrouter", &[8u8; 32]), None, "the wrong machine key does not decrypt it");
            let mut stored = std::fs::read(&path).unwrap();
            let last = stored.len() - 1;
            stored[last] ^= 0xff;
            std::fs::write(&path, &stored).unwrap();
            assert_eq!(read_with(&path, "openrouter", &key), None, "a modified file is refused");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn writing_replaces_and_removing_is_idempotent() {
            let dir = temp_dir("replace");
            let path = dir.join("credentials").join("openrouter.key");
            let key = [1u8; 32];
            write_with(&path, "openrouter", "first", &key).unwrap();
            write_with(&path, "openrouter", "second", &key).unwrap();
            assert_eq!(read_with(&path, "openrouter", &key).as_deref(), Some("second"));
            remove(&path).unwrap();
            remove(&path).unwrap();
            assert_eq!(read_with(&path, "openrouter", &key), None);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn the_machine_key_is_stable_and_usable() {
            let first = derive_key().expect("macOS provides a hardware UUID");
            let second = derive_key().unwrap();
            assert_eq!(first, second);
            assert!(first.iter().any(|&b| b != 0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_names_are_normalized_for_storage() {
        assert_eq!(normalize(" OpenRouter "), "openrouter");
        let path = key_path(&normalize(" OpenRouter ")).unwrap();
        assert_eq!(path.file_name().unwrap(), "openrouter.key");
        // Only the folder's name is checked: another test points the data folder elsewhere
        // while this one runs, so asking for it a second time can give a different answer.
        assert_eq!(path.parent().and_then(|dir| dir.file_name()).unwrap(), "credentials");
        assert_eq!(key_path(""), None, "no provider, no file");
    }
}
