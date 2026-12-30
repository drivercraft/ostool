//! Fixed windows shared by all Public requests. Only short-lived traffic budgets are volatile.
use crate::{api::error::ApiError, persistence::Database};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
pub(crate) const CAPACITY: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    AuthIp,
    CaptchaConfiguration,
    CaptchaConfigurationVerify,
    CaptchaTotal,
    Captcha,
    CaptchaVerify,
    MfaIp,
    RegisterIp,
    AdminLogin,
    WebLogin,
    LoginAccount,
    MfaUser,
    StepUp,
    MfaEnroll,
    MailTestUser,
    MailTestIp,
    RegistrationEmailIp,
    RegistrationEmailTotal,
    MailRecipientCooldown,
    MailRecipientTotal,
    MailIpTotal,
    MailGlobal,
    MailRequestIp,
    RegistrationEmailConfirm,
    ResetConfirm,
    EmailConfirm,
}

impl Scope {
    fn durable_name(self) -> Option<&'static str> {
        match self {
            Self::AuthIp
            | Self::CaptchaConfiguration
            | Self::CaptchaConfigurationVerify
            | Self::CaptchaTotal
            | Self::Captcha
            | Self::CaptchaVerify
            | Self::MfaIp => None,
            Self::RegisterIp => Some("register-ip"),
            Self::AdminLogin => Some("admin-login"),
            Self::WebLogin => Some("web-login"),
            Self::LoginAccount => Some("login-account"),
            Self::MfaUser => Some("mfa-user"),
            Self::StepUp => Some("step-up"),
            Self::MfaEnroll => Some("mfa-enroll"),
            Self::MailTestUser => Some("mail-test-user"),
            Self::MailTestIp => Some("mail-test-ip"),
            Self::RegistrationEmailIp => Some("registration-email-ip"),
            Self::RegistrationEmailTotal => Some("registration-email-total"),
            Self::MailRecipientCooldown => Some("mail-recipient-cooldown"),
            Self::MailRecipientTotal => Some("mail-recipient-total"),
            Self::MailIpTotal => Some("mail-ip-total"),
            Self::MailGlobal => Some("mail-global"),
            Self::MailRequestIp => Some("mail-request-ip"),
            Self::RegistrationEmailConfirm => Some("registration-email-confirm"),
            Self::ResetConfirm => Some("reset-confirm"),
            Self::EmailConfirm => Some("email-confirm"),
        }
    }
}

pub(crate) enum WindowResult {
    Allowed,
    Full,
    RetryAfterMillis(u64),
}

pub(crate) struct Window<T> {
    pub count: i32,
    pub expires: T,
}
impl<T: Ord> Window<T> {
    pub fn advance(&mut self, now: T, expires: T, max: i32) -> bool {
        if self.expires <= now {
            self.expires = expires;
            self.count = 0;
        }
        if self.count >= max {
            return false;
        }
        self.count += 1;
        true
    }
}

#[derive(Default)]
struct Traffic {
    windows: HashMap<(Scope, String), Window<Instant>>,
    next_expiry: Option<Instant>,
}
impl Traffic {
    fn limit(
        &mut self,
        key: (Scope, String),
        max: i32,
        ttl: Duration,
        now: Instant,
    ) -> Result<(), ApiError> {
        let expires = now.checked_add(ttl).ok_or_else(unavailable)?;
        if self.windows.len() >= CAPACITY && !self.windows.contains_key(&key) {
            if self.next_expiry.is_none_or(|deadline| deadline <= now) {
                self.windows.retain(|_, w| w.expires > now);
                self.next_expiry = self.windows.values().map(|w| w.expires).min();
            }
            if self.windows.len() >= CAPACITY {
                return Err(unavailable());
            }
        }
        let window = self
            .windows
            .entry(key)
            .or_insert(Window { count: 0, expires });
        if !window.advance(now, expires, max) {
            return Err(rejected((window.expires - now).as_millis() as u64));
        }
        self.next_expiry = Some(
            self.next_expiry
                .map_or(window.expires, |t| t.min(window.expires)),
        );
        Ok(())
    }
}

pub struct RateLimiter {
    traffic: Mutex<Traffic>,
    database: Database,
}

impl RateLimiter {
    pub fn new(database: Database) -> Self {
        Self {
            traffic: Mutex::default(),
            database,
        }
    }
    pub async fn limit(
        &self,
        scope: Scope,
        identity: &str,
        max: i32,
        seconds: i64,
    ) -> Result<(), ApiError> {
        if max <= 0 || !(1..=i64::from(u32::MAX)).contains(&seconds) {
            return Err(unavailable());
        }
        let hash = super::crypto::hash(identity);
        if let Some(name) = scope.durable_name() {
            match self
                .database
                .take_risk_window(name, &hash, max, seconds)
                .await
                .map_err(storage_error)?
            {
                WindowResult::Full => Err(unavailable()),
                WindowResult::RetryAfterMillis(ms) => Err(rejected(ms)),
                WindowResult::Allowed => Ok(()),
            }
        } else {
            self.traffic.lock().map_err(|_| unavailable())?.limit(
                (scope, hash),
                max,
                Duration::from_secs(seconds as u64),
                Instant::now(),
            )
        }
    }
    pub async fn clear(&self, scope: Scope, identity: &str) -> Result<(), ApiError> {
        let hash = super::crypto::hash(identity);
        if let Some(name) = scope.durable_name() {
            self.database
                .clear_risk_window(name, &hash)
                .await
                .map_err(storage_error)?;
        } else {
            self.traffic
                .lock()
                .map_err(|_| unavailable())?
                .windows
                .remove(&(scope, hash));
        }
        Ok(())
    }
}

fn rejected(ms: u64) -> ApiError {
    ApiError::new(
        axum::http::StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
        "操作过于频繁，请稍后重试",
    )
    .with_retry_after(ms.div_ceil(1000).max(1) as u32)
}
fn unavailable() -> ApiError {
    ApiError::service_unavailable("验证服务暂时不可用，请稍后重试")
}
fn storage_error(error: sqlx::Error) -> ApiError {
    log::error!("failed to persist rate limit: {error}");
    unavailable()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejected_traffic_never_renews_a_window_or_evicts_active_keys() {
        let mut traffic = Traffic::default();
        let now = Instant::now();
        let ttl = Duration::from_secs(5);
        for n in 0..CAPACITY {
            traffic
                .limit((Scope::Captcha, n.to_string()), 1, ttl, now)
                .unwrap();
        }
        for n in CAPACITY..2 * CAPACITY {
            assert_eq!(
                traffic
                    .limit((Scope::Captcha, n.to_string()), 1, ttl, now)
                    .unwrap_err()
                    .status,
                503
            );
        }
        let key = (Scope::Captcha, "0".to_owned());
        let rejected = traffic
            .limit(key.clone(), 1, ttl, now + Duration::from_secs(3))
            .unwrap_err();
        assert_eq!(rejected.retry_after, Some(2));
        assert_eq!(traffic.windows.len(), CAPACITY);
        traffic.limit(key, 1, ttl, now + ttl).unwrap();
        traffic
            .limit((Scope::AuthIp, "0".into()), 1, ttl, now + ttl)
            .unwrap();
        assert_eq!(traffic.windows.len(), 2);
    }
}
