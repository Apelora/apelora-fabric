// SPDX-License-Identifier: AGPL-3.0-only
//! Which Incus a job works in (ADR 0018). A job's sector is fixed when it is queued (copied
//! from its application); a home-sector job uses the worker's own connection, any other the
//! registered sector's address with the identity files this worker's
//! `APELORA_SECTOR_<credentials>_*` variables name.

use apelora_incus_adapter::Provider;
use apelora_persistence::{Outcome, Pool, StoreError};

/// The connection for a job in `sector` (`None`: the home sector), or the outcome that ends
/// this attempt: rejected when the sector is no longer registered (retrying cannot help), failed
/// (and retried) when this worker cannot build the connection, e.g. a missing identity file.
///
/// With `plane`, a sector's connection is fenced by the plane's record in that sector (ADR
/// 0027): it sends a change only while the record there confirms this plane.
pub async fn provider_for(
    pool: &Pool,
    home: &Provider,
    sector: Option<&str>,
    plane: Option<&std::sync::Arc<crate::plane::Plane>>,
) -> Result<Result<Provider, Outcome>, StoreError> {
    let Some(name) = sector else {
        return Ok(Ok(home.clone()));
    };
    let Some(row) = apelora_persistence::sectors::get(pool, name).await? else {
        return Ok(Err(Outcome::Rejected(format!(
            "sector {name} is not registered any more; nothing was changed"
        ))));
    };
    Ok(apelora_incus_adapter::config::sector_provider(
        |k| std::env::var(k).ok(),
        &row.name,
        &row.url,
        &row.credentials,
        home,
    )
    .map(|p| match plane {
        Some(plane) => p.fenced(plane.sector_fence(&row.name, &p, &row.projects)),
        None => p,
    })
    .map_err(|e| Outcome::Failed(format!("sector {name}: this worker cannot connect: {e}"))))
}
