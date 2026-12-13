use std::time::Duration;

use async_trait::async_trait;

/// Object-safe distributed lease seam for periodic background jobs (retention cleanup,
/// partition pruning, deferred push dispatch).
/// Self-hosted uses [`LocalSchedulerLock`] (always acquires); Cloud plugs in Postgres
/// advisory locks or Redis/NATS leases so multi-node deployments do not duplicate work.
#[async_trait]
pub trait SchedulerLock: Send + Sync {
    async fn try_acquire(&self, job_name: &str, ttl: Duration) -> bool;
}

/// Default single-node lease implementation for self-hosted deployments.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalSchedulerLock;

#[async_trait]
impl SchedulerLock for LocalSchedulerLock {
    async fn try_acquire(&self, _job_name: &str, _ttl: Duration) -> bool {
        true
    }
}
