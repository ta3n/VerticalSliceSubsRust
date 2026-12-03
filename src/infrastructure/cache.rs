//! A byte cache with a fixed time-to-live: Redis when configured, otherwise process-local.
//!
//! Redis calls go through a circuit breaker: after [`FAILURE_THRESHOLD`] consecutive failures the circuit opens
//! for [`OPEN_DURATION`] and every call fails at once (callers treat that as a miss) instead of each request
//! waiting for the connect and response timeouts. Then one call probes Redis: success closes the circuit,
//! failure opens it again.
//!
//! Redis entries use the layout of `Microsoft.Extensions.Caching.StackExchangeRedis` (instance name `subs:`, a
//! hash with `absexp`, `sldexp` and `data`, plus a key expiry) so .NET and Rust instances can share one Redis
//! during a rollout.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use redis::aio::{ConnectionManager, ConnectionManagerConfig};

use crate::config::RedisSettings;

const INSTANCE_NAME: &str = "subs:";
/// .NET ticks (100 ns) between 0001-01-01 and the Unix epoch.
const UNIX_EPOCH_TICKS: i128 = 621_355_968_000_000_000;
/// Consecutive failed Redis calls that open the circuit.
const FAILURE_THRESHOLD: u32 = 3;
/// How long an open circuit fails calls at once before letting one probe through.
const OPEN_DURATION: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("redis: {0}")]
    Redis(#[from] redis::RedisError),
    #[error("redis did not answer within {0:?}")]
    Timeout(Duration),
    /// Not attempted: the circuit is open after repeated failures.
    #[error("redis circuit open")]
    CircuitOpen,
}

impl CacheError {
    /// True when the call was not attempted because the circuit is open (the failure was already logged).
    pub fn is_circuit_open(&self) -> bool {
        matches!(self, Self::CircuitOpen)
    }
}

pub enum DistributedCache {
    Redis(RedisCache),
    Memory(moka::future::Cache<String, Vec<u8>>),
}

pub struct RedisCache {
    connection: ConnectionManager,
    ttl: Duration,
    timeout: Duration,
    breaker: CircuitBreaker,
}

impl DistributedCache {
    pub fn new(redis: Option<&RedisSettings>, ttl: Duration) -> Result<Self, CacheError> {
        match redis {
            None => Ok(Self::Memory(
                moka::future::Cache::builder().time_to_live(ttl).build(),
            )),
            Some(settings) => {
                let client = redis::Client::open(settings.url.as_str())?;
                // Lazy: a Redis that is down at startup degrades the cache instead of failing the service.
                let config = ConnectionManagerConfig::new()
                    .set_connection_timeout(Some(settings.connect_timeout))
                    .set_response_timeout(Some(settings.response_timeout))
                    .set_number_of_retries(1);
                Ok(Self::Redis(RedisCache {
                    connection: ConnectionManager::new_lazy_with_config(client, config)?,
                    ttl,
                    timeout: settings.connect_timeout + settings.response_timeout,
                    breaker: CircuitBreaker::default(),
                }))
            }
        }
    }

    /// How long an entry lives: a stale entry is gone at the latest this long after it was written.
    pub fn ttl(&self) -> Duration {
        match self {
            Self::Memory(cache) => cache.policy().time_to_live().unwrap_or_default(),
            Self::Redis(redis) => redis.ttl,
        }
    }

    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        match self {
            Self::Memory(cache) => Ok(cache.get(key).await),
            Self::Redis(redis) => {
                let mut command = redis::cmd("HGET");
                command.arg(format!("{INSTANCE_NAME}{key}")).arg("data");
                redis.run(command).await
            }
        }
    }

    pub async fn set(&self, key: &str, value: Vec<u8>) -> Result<(), CacheError> {
        match self {
            Self::Memory(cache) => {
                cache.insert(key.to_owned(), value).await;
                Ok(())
            }
            Self::Redis(redis) => {
                let key = format!("{INSTANCE_NAME}{key}");
                let expires = SystemTime::now() + redis.ttl;
                let nanos = expires.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as i128;
                let mut pipe = redis::pipe();
                pipe.atomic()
                    .cmd("HSET")
                    .arg(&key)
                    .arg("absexp")
                    .arg((UNIX_EPOCH_TICKS + nanos / 100).to_string())
                    .arg("sldexp")
                    .arg("-1")
                    .arg("data")
                    .arg(value)
                    .ignore()
                    .cmd("PEXPIRE")
                    .arg(&key)
                    .arg(redis.ttl.as_millis() as u64)
                    .ignore();
                redis.run_pipe(pipe).await
            }
        }
    }

    pub async fn remove(&self, key: &str) -> Result<(), CacheError> {
        match self {
            Self::Memory(cache) => {
                cache.invalidate(key).await;
                Ok(())
            }
            Self::Redis(redis) => {
                let mut command = redis::cmd("DEL");
                command.arg(format!("{INSTANCE_NAME}{key}"));
                redis.run::<i64>(command).await.map(|_| ())
            }
        }
    }
}

impl RedisCache {
    async fn run<T: redis::FromRedisValue>(&self, command: redis::Cmd) -> Result<T, CacheError> {
        let mut connection = self.connection.clone();
        self.guarded(async move { command.query_async(&mut connection).await })
            .await
    }

    async fn run_pipe(&self, pipe: redis::Pipeline) -> Result<(), CacheError> {
        let mut connection = self.connection.clone();
        self.guarded(async move { pipe.query_async::<()>(&mut connection).await })
            .await
    }

    /// Runs the call through the circuit breaker, bounded by the timeout.
    async fn guarded<T>(
        &self,
        call: impl Future<Output = Result<T, redis::RedisError>>,
    ) -> Result<T, CacheError> {
        self.breaker.admit(Instant::now(), self.timeout)?;
        let result = match tokio::time::timeout(self.timeout, call).await {
            Err(_) => Err(CacheError::Timeout(self.timeout)),
            Ok(result) => result.map_err(CacheError::from),
        };
        match &result {
            Ok(_) => self.breaker.succeeded(),
            Err(error) => self.breaker.failed(Instant::now(), error),
        }
        result
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Circuit {
    Closed {
        failures: u32,
    },
    Open {
        until: Instant,
    },
    /// One probe is in flight; it is abandoned (and another allowed) if it outlives the call timeout.
    Probing {
        since: Instant,
    },
}

struct CircuitBreaker(Mutex<Circuit>);

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self(Mutex::new(Circuit::Closed { failures: 0 }))
    }
}

impl CircuitBreaker {
    fn state(&self) -> std::sync::MutexGuard<'_, Circuit> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether a call may go to Redis now; an open circuit past its duration admits this call as the probe.
    fn admit(&self, now: Instant, call_timeout: Duration) -> Result<(), CacheError> {
        let mut state = self.state();
        match *state {
            Circuit::Closed { .. } => Ok(()),
            Circuit::Open { until } if now < until => Err(CacheError::CircuitOpen),
            Circuit::Probing { since } if now.duration_since(since) <= call_timeout => {
                Err(CacheError::CircuitOpen)
            }
            Circuit::Open { .. } | Circuit::Probing { .. } => {
                *state = Circuit::Probing { since: now };
                Ok(())
            }
        }
    }

    fn succeeded(&self) {
        let mut state = self.state();
        if !matches!(*state, Circuit::Closed { .. }) {
            tracing::info!("Redis circuit closed: the cache is used again");
        }
        *state = Circuit::Closed { failures: 0 };
    }

    fn failed(&self, now: Instant, error: &CacheError) {
        let mut state = self.state();
        let open = match *state {
            Circuit::Closed { failures } if failures + 1 < FAILURE_THRESHOLD => {
                *state = Circuit::Closed {
                    failures: failures + 1,
                };
                false
            }
            Circuit::Closed { .. } | Circuit::Probing { .. } => true,
            // A call admitted before the circuit opened: the circuit stays as it is.
            Circuit::Open { .. } => false,
        };
        if open {
            *state = Circuit::Open {
                until: now + OPEN_DURATION,
            };
            tracing::warn!(%error, open_for = ?OPEN_DURATION, "Redis circuit opened: the cache is bypassed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(2);

    fn failure() -> CacheError {
        CacheError::Timeout(TIMEOUT)
    }

    #[test]
    fn opens_after_consecutive_failures_and_fails_fast_while_open() {
        let breaker = CircuitBreaker::default();
        let t0 = Instant::now();
        for _ in 0..FAILURE_THRESHOLD - 1 {
            breaker.admit(t0, TIMEOUT).unwrap();
            breaker.failed(t0, &failure());
        }
        assert!(
            breaker.admit(t0, TIMEOUT).is_ok(),
            "still closed below the threshold"
        );
        breaker.failed(t0, &failure());
        assert!(
            breaker
                .admit(t0 + OPEN_DURATION / 2, TIMEOUT)
                .unwrap_err()
                .is_circuit_open()
        );
    }

    #[test]
    fn a_success_resets_the_failure_count() {
        let breaker = CircuitBreaker::default();
        let t0 = Instant::now();
        for _ in 0..FAILURE_THRESHOLD - 1 {
            breaker.failed(t0, &failure());
        }
        breaker.succeeded();
        breaker.failed(t0, &failure());
        assert!(breaker.admit(t0, TIMEOUT).is_ok());
    }

    #[test]
    fn after_the_open_duration_one_probe_decides() {
        let breaker = CircuitBreaker::default();
        let t0 = Instant::now();
        for _ in 0..FAILURE_THRESHOLD {
            breaker.failed(t0, &failure());
        }
        let later = t0 + OPEN_DURATION;
        assert!(breaker.admit(later, TIMEOUT).is_ok(), "the probe");
        assert!(breaker.admit(later, TIMEOUT).is_err(), "only one probe at a time");

        // A failed probe opens the circuit again.
        breaker.failed(later, &failure());
        assert!(breaker.admit(later + OPEN_DURATION / 2, TIMEOUT).is_err());

        // A successful probe closes it.
        let again = later + OPEN_DURATION;
        assert!(breaker.admit(again, TIMEOUT).is_ok());
        breaker.succeeded();
        assert!(breaker.admit(again, TIMEOUT).is_ok() && breaker.admit(again, TIMEOUT).is_ok());
    }

    #[test]
    fn an_abandoned_probe_does_not_keep_the_circuit_open() {
        let breaker = CircuitBreaker::default();
        let t0 = Instant::now();
        for _ in 0..FAILURE_THRESHOLD {
            breaker.failed(t0, &failure());
        }
        let probe = t0 + OPEN_DURATION;
        assert!(breaker.admit(probe, TIMEOUT).is_ok());
        // The probe's request was dropped and never reported back.
        assert!(
            breaker
                .admit(probe + TIMEOUT + Duration::from_millis(1), TIMEOUT)
                .is_ok()
        );
    }
}
