use umber::{Caller, Context, sqlx};

/// At most `max` calls in `hours`, which MUST NOT exceed a day.
pub struct Limit {
    pub route: &'static str,
    pub max: i64,
    pub hours: i32,
}

/// Records the call unless the caller, an address or a user id, is over the limit.
pub async fn throttled(context: &Context, caller: &str, limit: &Limit) -> sqlx::Result<bool> {
    let mut tx = context.begin(&Caller::service()).await?;
    // No window is longer than a day, so the table stays a day long.
    sqlx::query("delete from public.throttle where at < now() - interval '1 day'")
        .execute(&mut *tx)
        .await?;
    let recorded = sqlx::query(
        "insert into public.throttle (caller, route)
         select $1, $2 where $3 > (
           select count(*) from public.throttle
           where caller = $1 and route = $2 and at >= now() - make_interval(hours => $4)
         )",
    )
    .bind(caller)
    .bind(limit.route)
    .bind(limit.max)
    .bind(limit.hours)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(recorded.rows_affected() == 0)
}
