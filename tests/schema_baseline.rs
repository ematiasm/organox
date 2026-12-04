//! Baseline-shape guard: the schema produced by the squashed four-file
//! baseline in `migrations/` must still carry the engine-level objects that
//! enforce identity and history. The squash claim used to live only in a
//! comment; this test applies `migrations/` to a fresh database per run and
//! asserts the objects exist, so a missing or incomplete baseline file fails
//! CI instead of shipping a schema without engine-level enforcement.
//!
//! Every probe reads the Postgres catalogs (`pg_extension`, `pg_type`,
//! `pg_attribute`, `pg_constraint`, `pg_index`, `pg_trigger`) and joins on the
//! object's *table and column* rather than its assigned name, so a future
//! rename of an incidental object (an index or trigger name) does not break
//! the guard for the wrong reason. Runtime query API only, so the committed
//! offline cache in `.sqlx/` needs no regeneration.

use sqlx::PgPool;

/// Runs one catalog probe and fails with a message that names the missing
/// object and what losing it costs.
async fn expect_present(pool: &PgPool, probe: &'static str, what: &str, cost: &str) {
    let count: i64 = sqlx::query_scalar::<_, i64>(probe)
        .fetch_one(pool)
        .await
        .expect("catalog introspection query must run");
    assert!(
        count > 0,
        "baseline schema is missing {what} (0 matching rows in the catalogs): {cost}"
    );
}

#[sqlx::test]
async fn baseline_schema_enforces_identity_and_history(pool: sqlx::PgPool) {
    // 1. The `citext` extension is installed and `users.email` is typed as
    //    citext; without it the case-insensitive login identity degrades to a
    //    byte comparison and the unique email index stops deduplicating
    //    `Alice@x` vs `alice@x`.
    expect_present(
        &pool,
        "SELECT count(*) FROM pg_extension WHERE extname = 'citext'",
        "the citext extension",
        "users.email loses its case-insensitive semantics",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_attribute a \
         JOIN pg_class tbl ON tbl.oid = a.attrelid \
         JOIN pg_type t ON t.oid = a.atttypid \
         WHERE tbl.relname = 'users' \
           AND tbl.relkind = 'r' \
           AND a.attname = 'email' \
           AND NOT a.attisdropped \
           AND t.typname = 'citext' \
           AND t.typnamespace = 'public'::regnamespace",
        "the citext type on users.email",
        "login emails become case-sensitive and duplicates slip past the unique index",
    )
    .await;

    // 2. A primary key on `users` and a unique index or unique constraint
    //    whose key columns are exactly `email`; without a single-column unique
    //    key two rows can claim the same login identity.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_constraint c \
         JOIN pg_class tbl ON tbl.oid = c.conrelid \
         WHERE tbl.relname = 'users' AND c.contype = 'p'",
        "the primary key on users",
        "rows have no stable row identity and user references cannot be relied on",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_index i \
         JOIN pg_class tbl ON tbl.oid = i.indrelid \
         JOIN pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
         WHERE tbl.relname = 'users' \
           AND i.indisunique \
           AND i.indnkeyatts = 1 \
           AND a.attname = 'email' \
           AND NOT a.attisdropped",
        "the unique index/constraint covering users.email",
        "two accounts can register the same email address",
    )
    .await;

    // 3. A primary key on `sessions` and a foreign key from `sessions` to
    //    `users`; without the key session rows cannot be addressed, and
    //    without the foreign key sessions can outlive or dangle from users.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_constraint c \
         JOIN pg_class tbl ON tbl.oid = c.conrelid \
         WHERE tbl.relname = 'sessions' AND c.contype = 'p'",
        "the primary key on sessions",
        "sessions have no stable row identity and cannot be looked up safely",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_constraint c \
         JOIN pg_class src ON src.oid = c.conrelid \
         JOIN pg_class tgt ON tgt.oid = c.confrelid \
         WHERE c.contype = 'f' \
           AND src.relname = 'sessions' \
           AND tgt.relname = 'users'",
        "the foreign key from sessions to users",
        "sessions can reference users that do not exist",
    )
    .await;

    // 4. A unique index or constraint whose key columns are exactly `sku` on
    //    `products`; without it the same stock-keeping unit can be entered
    //    twice and inventory counts split across duplicates.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_index i \
         JOIN pg_class tbl ON tbl.oid = i.indrelid \
         JOIN pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
         WHERE tbl.relname = 'products' \
           AND i.indisunique \
           AND i.indnkeyatts = 1 \
           AND a.attname = 'sku' \
           AND NOT a.attisdropped",
        "the unique index/constraint covering products.sku",
        "duplicate SKUs split inventory across indistinguishable products",
    )
    .await;

    // 5. An append-only trigger on `stock_movements` (fires on UPDATE or
    //    DELETE) and a foreign key to `products` with ON DELETE RESTRICT;
    //    without them stock history can be rewritten and products deleted
    //    under movements that reference them.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_trigger t \
         JOIN pg_class tbl ON tbl.oid = t.tgrelid \
         WHERE tbl.relname = 'stock_movements' \
           AND NOT t.tgisinternal \
           AND (t.tgtype & (8 | 16)) <> 0",
        "an append-only trigger on stock_movements (UPDATE/DELETE)",
        "stock movement history can be edited or erased",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_constraint c \
         JOIN pg_class src ON src.oid = c.conrelid \
         JOIN pg_class tgt ON tgt.oid = c.confrelid \
         WHERE c.contype = 'f' \
           AND src.relname = 'stock_movements' \
           AND tgt.relname = 'products' \
           AND c.confdeltype = 'r'",
        "the foreign key from stock_movements to products with ON DELETE RESTRICT",
        "deleting a product cascades through or orphans its stock movements",
    )
    .await;

    // 6. An append-only trigger on `wallet_movements` (fires on UPDATE or
    //    DELETE); without it the money ledger can be rewritten after the fact.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_trigger t \
         JOIN pg_class tbl ON tbl.oid = t.tgrelid \
         WHERE tbl.relname = 'wallet_movements' \
           AND NOT t.tgisinternal \
           AND (t.tgtype & (8 | 16)) <> 0",
        "an append-only trigger on wallet_movements (UPDATE/DELETE)",
        "the wallet ledger can be silently rewritten, hiding money movements",
    )
    .await;
}
