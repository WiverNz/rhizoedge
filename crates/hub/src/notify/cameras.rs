//! Cameras in the observer: a camera whose last check failed
//! (`camera.unavailable`). MOD-16: the rules of one subject in its own module.
use super::*;

pub(super) async fn pass(pool: &SqlitePool, s: &Settings, now: i64) -> Result<()> {
    let rows = sqlx::query("SELECT camera_id,node_id,last_check_ok,provider='simulated' OR coalesce(simulated,0) simulated FROM cameras LEFT JOIN observer_nodes USING(node_id) WHERE last_check_ok IS NOT NULL").fetch_all(pool).await?;
    for r in rows {
        observe(
            pool,
            s,
            Rule::Camera,
            Object {
                node: r.get("node_id"),
                component: r.get("camera_id"),
                simulated: r.get("simulated"),
                ..Object::default()
            },
            !r.get::<bool, _>("last_check_ok"),
            false,
            now,
        )
        .await?;
    }
    Ok(())
}
