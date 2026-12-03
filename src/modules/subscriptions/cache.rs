//! Cache-aside view of [`SubscriptionResponse`] keyed by subscription id: filled on read and on
//! create/pause/resume/renew, dropped on cancel. Backend failures are logged and treated as a miss, so a Redis
//! outage degrades to database reads (entries expire after the TTL either way); while the Redis circuit is open
//! every call is a miss at once.
//!
//! A failed refresh after a commit would leave the previous state cached until the TTL. The subscription is then
//! marked pending: this instance reads it from the database, not the cache, while the eviction is retried in the
//! background with backoff until it succeeds or the entry has expired anyway. Only evictions are retried: a late
//! eviction costs one cache miss, while a late write could overwrite a newer state.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use uuid::Uuid;

use super::dto::SubscriptionResponse;
use crate::infrastructure::cache::{CacheError, DistributedCache};

/// First pause before retrying an eviction; it doubles up to [`MAX_RETRY_DELAY`].
const FIRST_RETRY_DELAY: Duration = Duration::from_millis(250);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct SubscriptionCache {
    cache: Arc<DistributedCache>,
    /// Subscriptions whose cached entry may be stale (a post-commit refresh failed and is being retried).
    pending: Arc<Mutex<HashSet<Uuid>>>,
}

fn key(id: Uuid) -> String {
    format!("subscriptions:{id}")
}

fn log_failure(error: &CacheError, id: Uuid, what: &str) {
    // An open circuit was logged once when it opened; one warning per call would flood the log.
    if error.is_circuit_open() {
        tracing::debug!(%error, subscription_id = %id, "{what}");
    } else {
        tracing::warn!(%error, subscription_id = %id, "{what}");
    }
}

impl SubscriptionCache {
    pub fn new(cache: Arc<DistributedCache>) -> Self {
        Self {
            cache,
            pending: Arc::default(),
        }
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashSet<Uuid>> {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub async fn get(&self, id: Uuid) -> Option<SubscriptionResponse> {
        if self.pending().contains(&id) {
            return None; // the cached entry may be older than the database
        }
        match self.cache.get(&key(id)).await {
            Ok(Some(bytes)) => match serde_json::from_slice(&bytes) {
                Ok(response) => Some(response),
                Err(error) => {
                    tracing::warn!(%error, subscription_id = %id, "Cached subscription is unreadable");
                    None
                }
            },
            Ok(None) => None,
            Err(error) => {
                log_failure(&error, id, "Cache read failed");
                None
            }
        }
    }

    /// Caches the response; false (logged) when the backend failed.
    pub async fn put(&self, response: &SubscriptionResponse) -> bool {
        let bytes = serde_json::to_vec(response).expect("a subscription response always serialises");
        match self.cache.set(&key(response.id), bytes).await {
            Ok(()) => true,
            Err(error) => {
                log_failure(&error, response.id, "Cache write failed");
                false
            }
        }
    }

    /// Drops the entry; false (logged) when the backend failed.
    pub async fn evict(&self, id: Uuid) -> bool {
        match self.cache.remove(&key(id)).await {
            Ok(()) => true,
            Err(error) => {
                log_failure(&error, id, "Cache eviction failed");
                false
            }
        }
    }

    /// Refreshes the entry after a commit. It runs as its own task, so a client that disconnects right after the
    /// commit (dropping the request) cannot leave the previous state cached; the response waits for the first
    /// attempt only, and a failure is retried in the background as an eviction.
    pub async fn put_after_commit(&self, response: SubscriptionResponse) {
        let cache = self.clone();
        let _ = tokio::spawn(async move {
            if !cache.put(&response).await {
                cache.retry_eviction(response.id);
            }
        })
        .await;
    }

    /// Drops the entry after a commit; see [`Self::put_after_commit`].
    pub async fn evict_after_commit(&self, id: Uuid) {
        let cache = self.clone();
        let _ = tokio::spawn(async move {
            if !cache.evict(id).await {
                cache.retry_eviction(id);
            }
        })
        .await;
    }

    /// Marks the subscription pending and keeps trying to drop its entry, until that succeeds or the entry has
    /// expired anyway (one TTL after the failure, since it was written before).
    fn retry_eviction(&self, id: Uuid) {
        if !self.pending().insert(id) {
            return; // a retry for this subscription is already running
        }
        let cache = self.clone();
        tokio::spawn(async move {
            let give_up = tokio::time::Instant::now() + cache.cache.ttl();
            let mut delay = FIRST_RETRY_DELAY;
            let evicted = loop {
                tokio::time::sleep(delay).await;
                if cache.evict(id).await {
                    break true;
                }
                if tokio::time::Instant::now() >= give_up {
                    break false;
                }
                delay = (delay * 2).min(MAX_RETRY_DELAY);
            };
            cache.pending().remove(&id);
            if evicted {
                tracing::info!(subscription_id = %id, "Stale cache entry evicted on retry");
            } else {
                tracing::warn!(subscription_id = %id, "Cache eviction kept failing until the entry expired");
            }
        });
    }
}
