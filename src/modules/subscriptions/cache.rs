//! Cache-aside view of [`SubscriptionResponse`] keyed by subscription id: filled on read and on
//! create/pause/resume/renew, dropped on cancel. Backend failures are logged and treated as a miss, so a Redis
//! outage degrades to database reads (entries expire after the TTL either way).

use std::sync::Arc;

use uuid::Uuid;

use super::dto::SubscriptionResponse;
use crate::infrastructure::cache::DistributedCache;

#[derive(Clone)]
pub struct SubscriptionCache(Arc<DistributedCache>);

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

    pub async fn put(&self, response: &SubscriptionResponse) {
        let bytes = serde_json::to_vec(response).expect("a subscription response always serialises");
        if let Err(error) = self.0.set(&key(response.id), bytes).await {
            tracing::warn!(%error, subscription_id = %response.id, "Cache write failed");
        }
    }

    pub async fn evict(&self, id: Uuid) {
        if let Err(error) = self.0.remove(&key(id)).await {
            tracing::warn!(%error, subscription_id = %id, "Cache eviction failed");
        }
    }

    /// Refreshes the entry after a commit. It runs as its own task, so a client that disconnects right after the
    /// commit (dropping the request) cannot leave the previous state cached; the response still waits for it.
    pub async fn put_after_commit(&self, response: SubscriptionResponse) {
        let cache = self.clone();
        let _ = tokio::spawn(async move { cache.put(&response).await }).await;
    }

    /// Drops the entry after a commit; see [`Self::put_after_commit`].
    pub async fn evict_after_commit(&self, id: Uuid) {
        let cache = self.clone();
        let _ = tokio::spawn(async move { cache.evict(id).await }).await;
    }
}
