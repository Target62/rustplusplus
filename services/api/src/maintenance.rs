//! Periodic cleanup of expired credentials and replay-protection state.

use crate::state::{AppState, now_ms};
use std::time::Duration;

/// Delete expired access tokens, old Steam nonces and long-dead device requests.
pub async fn prune(state: &AppState) -> Result<u64, sqlx::Error> {
    let now = now_ms();
    let mut n = 0;
    n += sqlx::query("DELETE FROM access_tokens WHERE expires_at < $1")
        .bind(now)
        .execute(&state.db)
        .await?
        .rows_affected();
    // Nonces older than the accepted skew can never validate again.
    n += sqlx::query("DELETE FROM steam_nonces WHERE seen_at < $1")
        .bind(now - 3_600_000)
        .execute(&state.db)
        .await?
        .rows_affected();
    n += sqlx::query("DELETE FROM device_auth_requests WHERE expires_at < $1")
        .bind(now - 86_400_000)
        .execute(&state.db)
        .await?
        .rows_affected();
    n += sqlx::query("DELETE FROM token_families WHERE expires_at < $1")
        .bind(now - 86_400_000)
        .execute(&state.db)
        .await?
        .rows_affected();
    // Sequence numbers that fell out of the replay window can never be accepted again.
    n += crate::seqguard::prune(&state.db).await?;
    Ok(n)
}

pub fn spawn(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(600));
        loop {
            tick.tick().await;
            match prune(&state).await {
                Ok(n) if n > 0 => tracing::info!(rows = n, "pruned expired rows"),
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "prune failed"),
            }
        }
    })
}
