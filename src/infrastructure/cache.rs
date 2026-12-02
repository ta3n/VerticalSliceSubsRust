//! A byte cache with a fixed time-to-live: Redis when configured, otherwise process-local.
//!
//! Redis entries use the layout of `Microsoft.Extensions.Caching.StackExchangeRedis` (instance name `subs:`, a
//! hash with `absexp`, `sldexp` and `data`, plus a key expiry) so .NET and Rust instances can share one Redis
//! during a rollout.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use redis::aio::{ConnectionManager, ConnectionManagerConfig};

use crate::config::RedisSettings;

const INSTANCE_NAME: &str = "subs:";
/// .NET ticks (100 ns) between 0001-01-01 and the Unix epoch.
const UNIX_EPOCH_TICKS: i128 = 621_355_968_000_000_000;

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("redis: {0}")]
    Redis(#[from] redis::RedisError),
    #[error("redis did not answer within {0:?}")]
    Timeout(Duration),
}

pub enum DistributedCache {
    Redis(RedisCache),
    Memory(moka::future::Cache<String, Vec<u8>>),
}

pub struct RedisCache {
    connection: ConnectionManager,
    ttl: Duration,
    timeout: Duration,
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
                }))
            }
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
        tokio::time::timeout(self.timeout, command.query_async(&mut connection))
            .await
            .map_err(|_| CacheError::Timeout(self.timeout))?
            .map_err(CacheError::from)
    }

    async fn run_pipe(&self, pipe: redis::Pipeline) -> Result<(), CacheError> {
        let mut connection = self.connection.clone();
        tokio::time::timeout(self.timeout, pipe.query_async::<()>(&mut connection))
            .await
            .map_err(|_| CacheError::Timeout(self.timeout))?
            .map_err(CacheError::from)
    }
}
