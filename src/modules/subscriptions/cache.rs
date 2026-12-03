//! Cache-aside view of [`SubscriptionResponse`] keyed by subscription id: filled on read and on
//! create/pause/resume/renew, dropped on cancel. Backend failures are logged and treated as a miss, so a Redis
//! outage degrades to database reads (entries expire after the TTL either way).
//!
//! A failed refresh after a commit would leave the previous state cached until the TTL, so it is retried in the
//! background as an eviction. Only evictions are retried: a late eviction costs one cache miss, while a late
//! write could overwrite a newer state.

use std::sync::Arc;
use std::time::Duration;

use uuid::Uuid;

use super::dto::SubscriptionResponse;
use crate::infrastructure::cache::DistributedCache;

#[derive(Clone)]
pub struct SubscriptionCache(Arc<DistributedCache>);

/// Pauses before each background eviction attempt after a failed post-commit refresh.
const EVICTION_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(200),
    Duration::from_secs(1),
    Duration::from_secs(5),
];

fn key(id: Uuid) -> String {
    format!("subscriptions:{id}")
}

impl SubscriptionCache {
    pub fn new(cache: Arc<DistributedCache>) -> Self {
        Self(cache)
    }

    pub async fn get(&self, id: Uuid) -> Option<SubscriptionResponse> {
        match self.0.get(&key(id)).await {
            Ok(Some(bytes)) => match serde_json::from_slice(&bytes) {
                Ok(response) => Some(response),
                Err(error) => {
                    tracing::warn!(%error, subscription_id = %id, "Cached subscription is unreadable");
                    None
                }
            },
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, subscription_id = %id, "Cache read failed");
                None
            }
        }
    }

    /// Caches the response; false (logged) when the backend failed.
    pub async fn put(&self, response: &SubscriptionResponse) -> bool {
        let bytes = serde_json::to_vec(response).expect("a subscription response always serialises");
        match self.0.set(&key(response.id), bytes).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, subscription_id = %response.id, "Cache write failed");
                false
            }
        }
    }

    /// Drops the entry; false (logged) when the backend failed.
    pub async fn evict(&self, id: Uuid) -> bool {
        match self.0.remove(&key(id)).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, subscription_id = %id, "Cache eviction failed");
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

    /// Keeps trying to drop the entry, so the state from before the commit is not served until the TTL.
    fn retry_eviction(&self, id: Uuid) {
        let cache = self.clone();
        tokio::spawn(async move {
            for delay in EVICTION_RETRY_DELAYS {
                tokio::time::sleep(delay).await;
                if cache.evict(id).await {
                    tracing::info!(subscription_id = %id, "Stale cache entry evicted on retry");
                    return;
                }
            }
            tracing::error!(subscription_id = %id, "Cache eviction kept failing: the entry may be stale until it expires");
        });
    }
}
