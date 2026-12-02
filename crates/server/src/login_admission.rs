use crate::error::AppError;
use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    task::JoinError,
};
use uuid::Uuid;
pub(crate) const LOGIN_BODY_LIMIT_BYTES: usize = 4 * 1024;
const ACCOUNT_BURST: u32 = 8;
const ACCOUNT_REFILL_INTERVAL: Duration = Duration::from_secs(15);
const ACCOUNT_ENTRY_CAPACITY: usize = 4096;
const RATE_ENTRY_TTL: Duration = Duration::from_secs(15 * 60);
const PASSWORD_WORK_LIMIT: usize = 4;

pub(crate) struct PasswordWork(OwnedSemaphorePermit);

impl PasswordWork {
    pub(crate) async fn run<T: Send + 'static>(
        self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, JoinError> {
        tokio::task::spawn_blocking(move || {
            let _permit = self.0;
            work()
        })
        .await
    }
}

#[derive(Clone)]
pub(crate) struct LoginAdmission {
    password_rates: Arc<Mutex<BoundedBuckets<Option<Uuid>>>>,
    password_work: Arc<Semaphore>,
}
impl Default for LoginAdmission {
    fn default() -> Self {
        Self::new(
            BucketPolicy::new(ACCOUNT_BURST, ACCOUNT_REFILL_INTERVAL),
            ACCOUNT_ENTRY_CAPACITY,
            RATE_ENTRY_TTL,
        )
    }
}
impl LoginAdmission {
    fn new(policy: BucketPolicy, capacity: usize, ttl: Duration) -> Self {
        Self {
            password_rates: Arc::new(Mutex::new(BoundedBuckets::new(policy, capacity, ttl))),
            password_work: Arc::new(Semaphore::new(PASSWORD_WORK_LIMIT)),
        }
    }
    pub(crate) fn check_password_attempt(&self, account_id: Option<Uuid>) -> Result<(), AppError> {
        self.password_rates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .check_at(account_id, Instant::now())
            .map_err(rate_limited)
    }

    pub(crate) fn acquire_password_work(&self) -> Result<PasswordWork, AppError> {
        self.password_work
            .clone()
            .try_acquire_owned()
            .map(PasswordWork)
            .map_err(|_| {
                AppError::too_many_requests_with_message(
                    1,
                    "password verification capacity is busy",
                )
            })
    }
}
fn rate_limited(delay: Duration) -> AppError {
    AppError::too_many_requests(retry_after_seconds(delay))
}

fn retry_after_seconds(delay: Duration) -> u64 {
    delay
        .as_secs()
        .saturating_add(u64::from(delay.subsec_nanos() != 0))
        .max(1)
}

#[derive(Clone, Copy)]
struct BucketPolicy {
    burst: u32,
    refill_interval: Duration,
}

impl BucketPolicy {
    fn new(burst: u32, refill_interval: Duration) -> Self {
        assert!(burst > 0);
        assert!(!refill_interval.is_zero());
        Self {
            burst,
            refill_interval,
        }
    }
}

#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    last_refill: Instant,
    last_seen: Instant,
}

impl Bucket {
    fn new(policy: BucketPolicy, now: Instant) -> Self {
        Self {
            tokens: f64::from(policy.burst),
            last_refill: now,
            last_seen: now,
        }
    }

    fn tokens_at(self, policy: BucketPolicy, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.last_refill);
        (self.tokens + elapsed.as_secs_f64() / policy.refill_interval.as_secs_f64())
            .min(f64::from(policy.burst))
    }

    fn take_token(&mut self, policy: BucketPolicy, now: Instant) -> Result<(), Duration> {
        self.tokens = self.tokens_at(policy, now);
        self.last_refill = now;
        self.last_seen = now;
        if self.tokens < 1.0 {
            return Err(self.delay_until_tokens(policy, 1.0, now));
        }
        self.tokens -= 1.0;
        Ok(())
    }

    fn delay_until_tokens(self, policy: BucketPolicy, wanted: f64, now: Instant) -> Duration {
        let missing = (wanted - self.tokens_at(policy, now)).max(0.0);
        Duration::from_secs_f64(missing * policy.refill_interval.as_secs_f64())
    }
}

struct BoundedBuckets<K> {
    entries: HashMap<K, Bucket>,
    policy: BucketPolicy,
    capacity: usize,
    entry_ttl: Duration,
}

impl<K> BoundedBuckets<K>
where
    K: Clone + Eq + Hash,
{
    fn new(policy: BucketPolicy, capacity: usize, entry_ttl: Duration) -> Self {
        assert!(capacity > 0);
        assert!(!entry_ttl.is_zero());
        Self {
            entries: HashMap::new(),
            policy,
            capacity,
            entry_ttl,
        }
    }

    fn check_at(&mut self, key: K, now: Instant) -> Result<(), Duration> {
        if let Some(entry) = self.entries.get_mut(&key) {
            if now.saturating_duration_since(entry.last_seen) >= self.entry_ttl {
                *entry = Bucket::new(self.policy, now);
            }
            return entry.take_token(self.policy, now);
        }
        self.make_room(now)?;
        self.entries
            .entry(key)
            .or_insert_with(|| Bucket::new(self.policy, now))
            .take_token(self.policy, now)
    }

    fn make_room(&mut self, now: Instant) -> Result<(), Duration> {
        if self.entries.len() < self.capacity {
            return Ok(());
        }
        self.entries
            .retain(|_, entry| now.saturating_duration_since(entry.last_seen) < self.entry_ttl);
        if self.entries.len() < self.capacity {
            return Ok(());
        }
        let evictable = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.tokens_at(self.policy, now) >= f64::from(self.policy.burst))
            .min_by_key(|(_, entry)| entry.last_seen)
            .map(|(key, _)| key.clone());
        if let Some(key) = evictable {
            self.entries.remove(&key);
            return Ok(());
        }
        let retry = self
            .entries
            .values()
            .map(|entry| {
                let until_full =
                    entry.delay_until_tokens(self.policy, f64::from(self.policy.burst), now);
                let until_expiry = self
                    .entry_ttl
                    .saturating_sub(now.saturating_duration_since(entry.last_seen));
                until_full.min(until_expiry)
            })
            .min()
            .unwrap_or(self.entry_ttl);
        Err(retry.max(Duration::from_nanos(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_rate_limits_distinguish_accounts_and_share_a_bucket_for_unknowns() {
        let admission = LoginAdmission::new(
            BucketPolicy::new(1, Duration::from_secs(60)),
            2,
            Duration::from_secs(300),
        );
        let first = Uuid::new_v4();
        admission.check_password_attempt(Some(first)).unwrap();
        assert!(admission.check_password_attempt(Some(first)).is_err());
        admission.check_password_attempt(None).unwrap();
        assert!(admission.check_password_attempt(None).is_err());
    }

    #[tokio::test]
    async fn cancelled_request_does_not_release_running_password_work() {
        let admission = LoginAdmission::default();
        let _other_slots: Vec<_> = (1..PASSWORD_WORK_LIMIT)
            .map(|_| admission.acquire_password_work().unwrap())
            .collect();
        let work = admission.acquire_password_work().unwrap();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let request = tokio::spawn(work.run(move || {
            started_tx.send(()).unwrap();
            finish_rx.blocking_recv().unwrap();
        }));
        started_rx.await.unwrap();
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        assert!(matches!(
            admission.acquire_password_work(),
            Err(error) if error.status == axum::http::StatusCode::TOO_MANY_REQUESTS
        ));
        finish_tx.send(()).unwrap();
        let _released =
            tokio::time::timeout(Duration::from_secs(5), admission.password_work.acquire())
                .await
                .expect("completed worker releases its slot")
                .unwrap();
    }

    #[test]
    fn bounded_buckets_expire_and_only_evict_replenished_entries() {
        let policy = BucketPolicy::new(1, Duration::from_secs(1));
        let ttl = Duration::from_secs(10);
        let mut buckets = BoundedBuckets::new(policy, 2, ttl);
        let now = Instant::now();
        buckets.check_at("first", now).unwrap();
        buckets
            .check_at("second", now + Duration::from_millis(100))
            .unwrap();
        assert!(
            buckets
                .check_at("third", now + Duration::from_millis(200))
                .is_err()
        );
        buckets
            .check_at("third", now + Duration::from_secs(2))
            .unwrap();
        assert!(!buckets.entries.contains_key("first"));
        buckets
            .check_at("after-expiry", now + ttl + Duration::from_secs(3))
            .unwrap();
        assert_eq!(buckets.entries.len(), 1);
    }

    #[test]
    fn a_returning_account_gets_a_fresh_bucket_after_expiry() {
        let policy = BucketPolicy::new(1, Duration::from_secs(60));
        let ttl = Duration::from_secs(10);
        let mut buckets = BoundedBuckets::new(policy, 2, ttl);
        let now = Instant::now();
        buckets.check_at("account", now).unwrap();
        assert_eq!(
            buckets.check_at("account", now),
            Err(policy.refill_interval)
        );
        buckets.check_at("account", now + ttl).unwrap();
        assert!(buckets.check_at("account", now + ttl).is_err());
    }
}
