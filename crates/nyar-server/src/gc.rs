use std::time::Duration;

use chrono::Utc;
use tokio::sync::watch;

use crate::ServerServices;

/// Retention and background garbage-collection policy for `nyar-server`.
#[derive(Debug, Clone)]
pub struct MaintenanceConfig {
    pub interval: Duration,
    pub event_retention_days: i64,
    pub session_retention_days: i64,
    pub pending_upload_ttl_hours: i64,
}

impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(3600),
            event_retention_days: 14,
            session_retention_days: 7,
            pending_upload_ttl_hours: 24,
        }
    }
}

impl MaintenanceConfig {
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Ok(v) = std::env::var("NYAR_EVENT_RETENTION_DAYS")
            && let Ok(days) = v.parse::<i64>()
            && days >= 1
        {
            cfg.event_retention_days = days;
        }
        cfg
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MaintenanceReport {
    pub pruned_events: u64,
    pub pruned_sessions: u64,
    pub pruned_pending_attachments: u64,
    pub pruned_tmp_blobs: u64,
}

/// Runs a single maintenance pass (coordinated via `services.scheduler_lock` so multi-node
/// deployments never duplicate retention work).
pub async fn run_maintenance_once(
    services: &ServerServices,
    cfg: &MaintenanceConfig,
) -> Option<MaintenanceReport> {
    let lease_ttl = cfg.interval.min(Duration::from_secs(600));
    if !services
        .scheduler_lock
        .try_acquire("maintenance_gc", lease_ttl)
        .await
    {
        return None;
    }

    let now = Utc::now();
    let event_cutoff = now - chrono::Duration::days(cfg.event_retention_days.max(1));
    let session_cutoff = now - chrono::Duration::days(cfg.session_retention_days.max(1));
    let pending_cutoff = now - chrono::Duration::hours(cfg.pending_upload_ttl_hours.max(1));
    let tmp_age = Duration::from_secs(
        u64::try_from(cfg.pending_upload_ttl_hours.max(1))
            .unwrap_or(24)
            .saturating_mul(3600),
    );

    let pruned_events = services
        .events
        .prune_workspace_events_before(event_cutoff)
        .await
        .unwrap_or(0);
    let pruned_sessions = services
        .auth_store
        .prune_expired_sessions(session_cutoff)
        .await
        .unwrap_or(0);
    let pruned_pending_attachments = services
        .attachments
        .prune_stale_pending_attachments(pending_cutoff)
        .await
        .unwrap_or(0);
    let pruned_tmp_blobs = services.blobs.prune_tmp(tmp_age).await.unwrap_or(0);

    let report = MaintenanceReport {
        pruned_events,
        pruned_sessions,
        pruned_pending_attachments,
        pruned_tmp_blobs,
    };
    if report.pruned_events > 0
        || report.pruned_sessions > 0
        || report.pruned_pending_attachments > 0
        || report.pruned_tmp_blobs > 0
    {
        tracing::info!(?report, "completed maintenance GC pass");
    }
    Some(report)
}

/// Spawns a periodic background maintenance loop that terminates cleanly when `shutdown` fires.
pub fn spawn_maintenance_loop(
    services: ServerServices,
    cfg: MaintenanceConfig,
    mut shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker =
            tokio::time::interval_at(tokio::time::Instant::now() + cfg.interval, cfg.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    let _ = run_maintenance_once(&services, &cfg).await;
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    })
}
