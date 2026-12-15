use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// Schreibt einen Audit-Eintrag. Fehler werden nur geloggt, damit ein
/// Audit-Problem nie die eigentliche Aktion blockiert.
pub async fn log(
    db: &PgPool,
    user_id: Option<Uuid>,
    device_id: Option<Uuid>,
    action: &str,
    detail: Value,
) {
    if let Err(e) = sqlx::query(
        "INSERT INTO audit_log (user_id, device_id, action, detail) VALUES ($1, $2, $3, $4)",
    )
    .bind(user_id)
    .bind(device_id)
    .bind(action)
    .bind(detail)
    .execute(db)
    .await
    {
        tracing::warn!("Audit-Eintrag fehlgeschlagen ({action}): {e}");
    }
}
