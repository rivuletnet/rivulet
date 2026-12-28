//! Accounts, login sessions and login rate limiting for the HTTP transport.
use crate::{
    access::{Caller, operation_level},
    password::{random, verify_password},
};
use rivulet_config::control::{Account, PasswordHash};
use std::{
    collections::HashMap,
    fmt,
    net::IpAddr,
    sync::{Mutex, RwLock},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::{Semaphore, watch};

/// Login throttling: once an address has `free_failures` failed logins, its
/// next attempt waits `base_delay` after the last failure, doubling with every
/// further failure up to `max_delay`. Addresses are forgotten `forget_after` their last failure.
#[derive(Clone, Debug)]
pub struct LoginLimits {
    /// Failures allowed before throttling starts.
    pub free_failures: u32,
    /// First lockout.
    pub base_delay: Duration,
    /// Longest lockout.
    pub max_delay: Duration,
    /// Idle time after which an address starts over.
    pub forget_after: Duration,
    /// Addresses tracked at most; the stalest is dropped beyond this.
    pub tracked: usize,
    /// Password verifications running at once; more logins wait.
    pub concurrent_hashes: usize,
}
impl Default for LoginLimits {
    fn default() -> Self {
        Self {
            free_failures: 5,
            base_delay: Duration::from_secs(30),
            max_delay: Duration::from_secs(15 * 60),
            forget_after: Duration::from_secs(60 * 60),
            tracked: 4096,
            concurrent_hashes: 2,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Failures {
    count: u32,
    last: Instant,
}

/// Why a login failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginError {
    /// Unknown account or wrong password; the two are not distinguished.
    Rejected,
    /// Too many recent failures from this address; retry after the delay.
    Throttled(Duration),
}

/// A session created by a successful login.
#[derive(Clone)]
pub struct NewSession {
    /// Opaque cookie value.
    pub token: String,
    /// How long the cookie lasts.
    pub ttl: Duration,
}
impl fmt::Debug for NewSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewSession")
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

/// What a session cookie currently grants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    /// Account name.
    pub username: String,
    /// The account's highest operation level, as on the wire.
    pub level: crate::methods::OperationLevel,
    /// When the session ends, in Unix milliseconds.
    pub expires_at_ms: u64,
}

struct Session {
    username: String,
    /// The password hash the session was created under: changing the
    /// password ends the account's sessions.
    hash: PasswordHash,
    expires: Instant,
}

struct Accounts {
    by_name: HashMap<String, Account>,
    ttl: Duration,
}

/// Accounts and sessions shared by every HTTP listener. Replacing the
/// accounts takes effect immediately: removed accounts and changed passwords
/// end their sessions, and level changes apply to the next request.
pub struct Auth {
    accounts: RwLock<Accounts>,
    sessions: Mutex<HashMap<String, Session>>,
    failures: Mutex<HashMap<IpAddr, Failures>>,
    limits: LoginLimits,
    hashing: Semaphore,
    /// Bumped whenever sessions may have ended other than by expiry.
    changed: watch::Sender<()>,
    /// Verified against when the account is unknown, so timing does not tell
    /// which names exist.
    decoy: PasswordHash,
}
impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Auth")
            .field("accounts", &self.accounts.read().unwrap().by_name.len())
            .field("sessions", &self.sessions.lock().unwrap().len())
            .finish_non_exhaustive()
    }
}
impl Default for Auth {
    fn default() -> Self {
        Self::new(LoginLimits::default())
    }
}

fn now_ms(after: Duration) -> u64 {
    (SystemTime::now() + after)
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl Auth {
    /// No accounts until [`Auth::configure`].
    pub fn new(limits: LoginLimits) -> Self {
        let mut salt = vec![0; 16];
        random(&mut salt);
        Self {
            accounts: RwLock::new(Accounts {
                by_name: HashMap::new(),
                ttl: rivulet_config::control::DEFAULT_SESSION_TTL,
            }),
            sessions: Mutex::default(),
            failures: Mutex::default(),
            hashing: Semaphore::new(limits.concurrent_hashes.max(1)),
            limits,
            changed: watch::channel(()).0,
            decoy: PasswordHash {
                memory_kib: crate::password::DEFAULT_MEMORY_KIB,
                time: crate::password::DEFAULT_TIME,
                lanes: crate::password::DEFAULT_LANES,
                salt,
                hash: vec![0; 32],
            },
        }
    }

    /// Replaces the accounts and the lifetime of new sessions.
    pub fn configure(&self, accounts: &[Account], session_ttl: Duration) {
        let by_name: HashMap<String, Account> = accounts
            .iter()
            .map(|a| (a.username.clone(), a.clone()))
            .collect();
        let mut ended = false;
        self.sessions.lock().unwrap().retain(|_, s| {
            let keep = by_name
                .get(&s.username)
                .is_some_and(|a| a.password_hash == s.hash);
            ended |= !keep;
            keep
        });
        let mut current = self.accounts.write().unwrap();
        let levels_changed = current.by_name.len() != by_name.len()
            || current
                .by_name
                .iter()
                .any(|(name, a)| by_name.get(name).is_none_or(|b| b.level != a.level));
        *current = Accounts {
            by_name,
            ttl: session_ttl,
        };
        drop(current);
        if ended || levels_changed {
            self.changed.send_replace(());
        }
    }

    /// Checks a password, creating a session on success. Failures from
    /// `peer` are throttled.
    pub async fn login(
        &self,
        peer: IpAddr,
        username: &str,
        password: &str,
    ) -> Result<NewSession, LoginError> {
        if let Some(wait) = self.throttled(peer) {
            return Err(LoginError::Throttled(wait));
        }
        let account = self.accounts.read().unwrap().by_name.get(username).cloned();
        let hash = account
            .as_ref()
            .map_or_else(|| self.decoy.clone(), |a| a.password_hash.clone());
        let ok = {
            let _permit = self.hashing.acquire().await.expect("never closed");
            let password = password.to_owned();
            tokio::task::spawn_blocking(move || verify_password(&password, &hash))
                .await
                .unwrap_or(false)
        };
        let Some(account) = account.filter(|_| ok) else {
            self.record_failure(peer);
            return Err(LoginError::Rejected);
        };
        self.failures.lock().unwrap().remove(&peer);
        let mut bytes = [0; 32];
        random(&mut bytes);
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let ttl = self.accounts.read().unwrap().ttl;
        let mut sessions = self.sessions.lock().unwrap();
        let now = Instant::now();
        sessions.retain(|_, s| s.expires > now);
        sessions.insert(
            token.clone(),
            Session {
                username: account.username,
                hash: account.password_hash,
                expires: now + ttl,
            },
        );
        Ok(NewSession { token, ttl })
    }

    /// Ends a session.
    pub fn logout(&self, token: &str) {
        if self.sessions.lock().unwrap().remove(token).is_some() {
            self.changed.send_replace(());
        }
    }

    /// What the session currently grants, if it is still valid.
    pub fn session(&self, token: &str) -> Option<SessionInfo> {
        let (username, expires) = {
            let mut sessions = self.sessions.lock().unwrap();
            let session = sessions.get(token)?;
            if session.expires <= Instant::now() {
                sessions.remove(token);
                return None;
            }
            (session.username.clone(), session.expires)
        };
        let level = self.accounts.read().unwrap().by_name.get(&username)?.level;
        Some(SessionInfo {
            username,
            level: operation_level(level),
            expires_at_ms: now_ms(expires.saturating_duration_since(Instant::now())),
        })
    }

    pub(crate) fn caller(&self, token: &str) -> Option<Caller> {
        self.session(token).map(|info| Caller {
            actor: Some(info.username),
            max_level: info.level,
        })
    }

    /// Resolves once the session is no longer valid: expired, logged out,
    /// or its account removed or its password changed.
    pub(crate) async fn ended(&self, token: &str) {
        let mut changed = self.changed.subscribe();
        loop {
            changed.mark_unchanged();
            let expires = match self.sessions.lock().unwrap().get(token) {
                Some(s) if s.expires > Instant::now() => s.expires,
                _ => return,
            };
            if self.session(token).is_none() {
                return;
            }
            tokio::select! {
                _ = changed.changed() => (),
                () = tokio::time::sleep_until(expires.into()) => (),
            }
        }
    }

    fn delay(&self, count: u32) -> Option<Duration> {
        let over = count.checked_sub(self.limits.free_failures)?;
        Some(
            self.limits
                .base_delay
                .saturating_mul(1u32.checked_shl(over.min(31)).unwrap_or(u32::MAX))
                .min(self.limits.max_delay),
        )
    }

    fn throttled(&self, peer: IpAddr) -> Option<Duration> {
        let failures = *self.failures.lock().unwrap().get(&peer)?;
        let until = failures.last + self.delay(failures.count)?;
        until.checked_duration_since(Instant::now())
    }

    fn record_failure(&self, peer: IpAddr) {
        let now = Instant::now();
        let mut failures = self.failures.lock().unwrap();
        let forget = self.limits.forget_after;
        failures.retain(|_, f| now.duration_since(f.last) < forget);
        if failures.len() >= self.limits.tracked
            && !failures.contains_key(&peer)
            && let Some(stalest) = failures
                .iter()
                .min_by_key(|(_, f)| f.last)
                .map(|(ip, _)| *ip)
        {
            failures.remove(&stalest);
        }
        let entry = failures.entry(peer).or_insert(Failures {
            count: 0,
            last: now,
        });
        entry.count = entry.count.saturating_add(1);
        entry.last = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password::hash_password_with;
    use rivulet_config::control::AccessLevel;
    use std::net::Ipv4Addr;

    fn account(name: &str, password: &str, level: AccessLevel) -> Account {
        Account {
            username: name.into(),
            password_hash: PasswordHash::parse(&hash_password_with(password, 8, 1, 1).unwrap())
                .unwrap(),
            level,
        }
    }

    fn limits() -> LoginLimits {
        LoginLimits {
            free_failures: 2,
            base_delay: Duration::from_millis(200),
            max_delay: Duration::from_millis(500),
            ..LoginLimits::default()
        }
    }

    const PEER: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    #[tokio::test]
    async fn login_session_and_logout() {
        let auth = Auth::default();
        auth.configure(
            &[account("admin", "pw", AccessLevel::Destructive)],
            Duration::from_secs(60),
        );
        assert_eq!(
            auth.login(PEER, "admin", "wrong").await.unwrap_err(),
            LoginError::Rejected
        );
        assert_eq!(
            auth.login(PEER, "nobody", "pw").await.unwrap_err(),
            LoginError::Rejected
        );
        let session = auth.login(PEER, "admin", "pw").await.unwrap();
        assert_eq!(session.token.len(), 64);
        let info = auth.session(&session.token).unwrap();
        assert_eq!(info.username, "admin");
        assert_eq!(info.level, crate::methods::OperationLevel::Destructive);
        assert!(auth.session("nope").is_none());
        auth.logout(&session.token);
        assert!(auth.session(&session.token).is_none());
    }

    #[tokio::test]
    async fn throttles_failures_per_address() {
        let auth = Auth::new(limits());
        auth.configure(
            &[account("admin", "pw", AccessLevel::ReadOnly)],
            Duration::from_secs(60),
        );
        let other = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
        for _ in 0..2 {
            assert_eq!(
                auth.login(PEER, "admin", "x").await.unwrap_err(),
                LoginError::Rejected
            );
        }
        // Even the right password waits out the lockout.
        assert!(matches!(
            auth.login(PEER, "admin", "pw").await,
            Err(LoginError::Throttled(d)) if d <= Duration::from_millis(200)
        ));
        auth.login(other, "admin", "pw").await.unwrap();
        tokio::time::sleep(Duration::from_millis(220)).await;
        auth.login(PEER, "admin", "pw").await.unwrap();
        // Success starts the address over.
        assert_eq!(
            auth.login(PEER, "admin", "x").await.unwrap_err(),
            LoginError::Rejected
        );
    }

    #[tokio::test]
    async fn expiry_and_reconfiguration_end_sessions() {
        let auth = Auth::new(limits());
        let admin = account("admin", "pw", AccessLevel::Destructive);
        let reader = account("reader", "pw", AccessLevel::ReadOnly);
        auth.configure(&[admin.clone(), reader.clone()], Duration::from_millis(100));
        let short = auth.login(PEER, "reader", "pw").await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), auth.ended(&short.token))
            .await
            .expect("expiry ends the session");
        assert!(auth.session(&short.token).is_none());

        auth.configure(&[admin.clone(), reader.clone()], Duration::from_secs(60));
        let a = auth.login(PEER, "admin", "pw").await.unwrap();
        let r = auth.login(PEER, "reader", "pw").await.unwrap();
        // Raising the level applies to the existing session.
        let promoted = Account {
            level: AccessLevel::ModifyState,
            ..reader.clone()
        };
        auth.configure(&[admin.clone(), promoted], Duration::from_secs(60));
        assert_eq!(
            auth.caller(&r.token).unwrap().max_level,
            crate::methods::OperationLevel::ModifyState
        );
        // A new password ends the account's sessions; removal too.
        let ended = auth.ended(&a.token);
        tokio::pin!(ended);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut ended)
                .await
                .is_err()
        );
        auth.configure(
            &[account("admin", "new", AccessLevel::Destructive)],
            Duration::from_secs(60),
        );
        tokio::time::timeout(Duration::from_secs(1), ended)
            .await
            .unwrap();
        assert!(auth.session(&a.token).is_none());
        assert!(auth.session(&r.token).is_none());
    }
}
