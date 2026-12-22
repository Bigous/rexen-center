//! The bearer token of the HTTP transport ([`crate::http`]).
//!
//! It lives in the OS keyring, under one account of the console's service
//! name ([`TOKEN_ACCOUNT`]), and nowhere else: without a keyring the HTTP
//! transport does not start. It is made on the first start, printed by
//! `rexencenter --mcp-token` and replaced by `--mcp-token --rotate`.
//!
//! A running server reads the entry again every few seconds
//! ([`TokenGuard`]), so a replaced or deleted token stops working without a
//! restart.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use xen_core::secrets::{SecretError, SecretStore};

/// The keyring account the token is saved under. Saved passwords are
/// under `user@https://host:port`, so no server's entry has this name.
pub const TOKEN_ACCOUNT: &str = "mcp-http-token";

/// The one keyring entry the MCP server may write: the token's. Every
/// other account is out of reach, for reading too.
pub struct TokenStore(Arc<dyn SecretStore>);

impl std::fmt::Debug for TokenStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenStore")
    }
}

impl TokenStore {
    pub fn new(secrets: Arc<dyn SecretStore>) -> Self {
        Self(secrets)
    }

    fn get(&self) -> Result<Option<String>, SecretError> {
        Ok(self.0.get(TOKEN_ACCOUNT)?.filter(|t| !t.is_empty()))
    }

    /// The saved token, made now if there is none.
    pub fn load_or_create(&self) -> Result<String, SecretError> {
        match self.get()? {
            Some(token) => Ok(token),
            None => self.create(),
        }
    }

    /// Replaces the token; the old one stops working.
    pub fn rotate(&self) -> Result<String, SecretError> {
        // Deleted first, not only overwritten: on Linux each login session
        // may hold its own cached copy of an entry (keyutils), and only
        // deleting it takes the old one away from a server running in
        // another session.
        self.0.delete(TOKEN_ACCOUNT)?;
        self.create()
    }

    fn create(&self) -> Result<String, SecretError> {
        let token = random_hex()
            .ok_or_else(|| SecretError("the system gave no random bytes for a token".into()))?;
        self.0.set(TOKEN_ACCOUNT, &token)?;
        Ok(token)
    }
}

/// 256 random bits as hexadecimal digits: a token, or a session id.
pub(crate) fn random_hex() -> Option<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Checks the token of each request, in constant time, against the
/// keyring's.
pub struct TokenGuard {
    store: Arc<TokenStore>,
    /// How long the keyring's answer is used before asking again.
    refresh: Duration,
    /// Tokens are compared by their HMAC under a key of this process.
    key: hmac::Key,
    held: tokio::sync::Mutex<Held>,
}

struct Held {
    tag: Option<hmac::Tag>,
    read: Instant,
}

impl std::fmt::Debug for TokenGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenGuard")
    }
}

impl TokenGuard {
    /// Reads the token, making one if there is none.
    pub async fn open(store: TokenStore, refresh: Duration) -> Result<Self, SecretError> {
        let key = hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map_err(|_| SecretError("the system gave no random bytes".into()))?;
        let store = Arc::new(store);
        let reader = store.clone();
        let token = blocking(move || reader.load_or_create()).await?;
        let tag = Some(hmac::sign(&key, token.as_bytes()));
        Ok(Self {
            store,
            refresh,
            key,
            held: tokio::sync::Mutex::new(Held {
                tag,
                read: Instant::now(),
            }),
        })
    }

    /// Whether `candidate` is the token.
    pub async fn accepts(&self, candidate: &str) -> bool {
        let mut held = self.held.lock().await;
        if held.read.elapsed() >= self.refresh {
            let store = self.store.clone();
            match blocking(move || store.get()).await {
                // A deleted token lets nobody in.
                Ok(token) => held.tag = token.map(|t| hmac::sign(&self.key, t.as_bytes())),
                // A keyring locked meanwhile does not end the session.
                Err(e) => {
                    tracing::warn!(error = %e, "the keyring did not answer; using the MCP token read before");
                }
            }
            held.read = Instant::now();
        }
        held.tag
            .as_ref()
            .is_some_and(|tag| hmac::verify(&self.key, candidate.as_bytes(), tag.as_ref()).is_ok())
    }
}

/// The keyring blocks (D-Bus on Linux), so it is asked off the runtime.
async fn blocking<T: Send + 'static>(
    ask: impl FnOnce() -> Result<T, SecretError> + Send + 'static,
) -> Result<T, SecretError> {
    tokio::task::spawn_blocking(ask)
        .await
        .unwrap_or_else(|_| Err(SecretError("the keyring request failed".into())))
}

#[cfg(test)]
mod tests {
    use xen_core::MemorySecretStore;

    use super::*;

    #[test]
    fn the_token_is_made_once_and_replaced_on_request() {
        let secrets = Arc::new(MemorySecretStore::new());
        let store = TokenStore::new(secrets.clone());
        let first = store.load_or_create().unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(store.load_or_create().unwrap(), first);
        let second = store.rotate().unwrap();
        assert_ne!(first, second);
        assert_eq!(store.load_or_create().unwrap(), second);
        // The only entry it wrote.
        assert_eq!(secrets.accounts(), [TOKEN_ACCOUNT]);
        assert!(!format!("{store:?}").contains(&second));
    }

    #[tokio::test]
    async fn a_running_guard_follows_the_keyring() {
        let secrets = Arc::new(MemorySecretStore::new());
        let guard = TokenGuard::open(TokenStore::new(secrets.clone()), Duration::ZERO)
            .await
            .unwrap();
        let store = TokenStore::new(secrets.clone());
        let first = store.load_or_create().unwrap();
        assert!(guard.accepts(&first).await);
        assert!(!guard.accepts("").await);
        assert!(!guard.accepts(&first[..63]).await);
        let second = store.rotate().unwrap();
        assert!(!guard.accepts(&first).await);
        assert!(guard.accepts(&second).await);
        secrets.delete(TOKEN_ACCOUNT).unwrap();
        assert!(!guard.accepts(&second).await);
        assert!(!guard.accepts("").await);
    }
}
