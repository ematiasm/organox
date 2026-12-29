//! Baseline-shape guard: the schema produced by `migrations/0001_init.sql`
//! must carry the engine-level objects that enforce identity, double-entry
//! accounting, and append-only history. This test applies `migrations/` to a
//! fresh database per run and asserts the objects exist, so a missing or
//! incomplete schema object fails CI instead of shipping without engine-level
//! enforcement.
//!
//! Every probe reads the Postgres catalogs (`pg_extension`, `pg_type`,
//! `pg_attribute`, `pg_constraint`, `pg_index`, `pg_trigger`), is scoped to the
//! `public` schema, and never matches on the incidental index or trigger name,
//! so a future rename does not break the guard for the wrong reason. Where the
//! *shape* is the guarantee (the single-column unique keys, the sessions to
//! users link, the events an append-only trigger covers) the probe joins on
//! columns and key attributes; where only the object's presence is the
//! guarantee it joins on the table. Runtime query API only, so the committed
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
    // 1. The `citext` extension is installed and `users.username` and
    //    `users.email` are typed as citext; without it the case-insensitive
    //    login identity degrades to a byte comparison and unique indexes stop
    //    deduplicating `Alice` vs `alice`.
    expect_present(
        &pool,
        "SELECT count(*) FROM pg_extension WHERE extname = 'citext'",
        "the citext extension",
        "users.username and users.email lose their case-insensitive semantics",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_attribute a \
         JOIN pg_class tbl ON tbl.oid = a.attrelid \
         JOIN pg_type t ON t.oid = a.atttypid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'users' \
           AND tbl.relkind = 'r' \
           AND a.attname = 'username' \
           AND NOT a.attisdropped \
           AND t.typname = 'citext' \
           AND t.typnamespace = 'public'::regnamespace",
        "the citext type on users.username",
        "login usernames become case-sensitive and duplicates slip past the unique index",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_attribute a \
         JOIN pg_class tbl ON tbl.oid = a.attrelid \
         JOIN pg_type t ON t.oid = a.atttypid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'users' \
           AND tbl.relkind = 'r' \
           AND a.attname = 'email' \
           AND NOT a.attisdropped \
           AND t.typname = 'citext' \
           AND t.typnamespace = 'public'::regnamespace",
        "the citext type on users.email",
        "optional staff emails become case-sensitive and duplicates slip past the partial unique index",
    )
    .await;

    // 2. A primary key on `users`, an unconditional unique index on `username`
    //    (the login identity), and a partial unique index on optional `email`.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_constraint c \
         JOIN pg_class tbl ON tbl.oid = c.conrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'users' \
           AND c.contype = 'p'",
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
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'users' \
           AND i.indisunique \
           AND i.indisvalid \
           AND i.indpred IS NULL \
           AND i.indnkeyatts = 1 \
           AND a.attname = 'username' \
           AND NOT a.attisdropped",
        "the unconditional unique index covering users.username",
        "two accounts can register the same login username",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_index i \
         JOIN pg_class tbl ON tbl.oid = i.indrelid \
         JOIN pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'users' \
           AND i.indisunique \
           AND i.indisvalid \
           AND i.indpred IS NOT NULL \
           AND i.indnkeyatts = 1 \
           AND a.attname = 'email' \
           AND NOT a.attisdropped",
        "the partial unique index covering optional users.email",
        "two accounts with non-null emails can register the same address",
    )
    .await;

    // 3. A primary key on `sessions` and a foreign key from `sessions.user_id`
    //    to `users.id`; without the key session rows cannot be addressed, and
    //    without the foreign key sessions can outlive or dangle from users.
    //    `conkey` and `confkey` are int2[] and therefore 1-based, unlike
    //    `pg_index.indkey`, which is an int2vector and 0-based.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_constraint c \
         JOIN pg_class tbl ON tbl.oid = c.conrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'sessions' \
           AND c.contype = 'p'",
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
         JOIN pg_attribute sc \
           ON sc.attrelid = c.conrelid AND sc.attnum = (c.conkey)[1] \
         JOIN pg_attribute tc \
           ON tc.attrelid = c.confrelid AND tc.attnum = (c.confkey)[1] \
         WHERE src.relnamespace = 'public'::regnamespace \
           AND tgt.relnamespace = 'public'::regnamespace \
           AND c.contype = 'f' \
           AND src.relname = 'sessions' \
           AND tgt.relname = 'users' \
           AND sc.attname = 'user_id' \
           AND tc.attname = 'id'",
        "the foreign key from sessions.user_id to users.id",
        "sessions can reference users that do not exist",
    )
    .await;

    // 4. A unique index or constraint whose key columns are exactly `sku` on
    //    `products`. It is partial by design (`WHERE sku IS NOT NULL`: a
    //    product without a code is allowed, two products with the same code are
    //    not), so only validity is required here, not `indpred IS NULL`.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_index i \
         JOIN pg_class tbl ON tbl.oid = i.indrelid \
         JOIN pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'products' \
           AND i.indisunique \
           AND i.indisvalid \
           AND i.indnkeyatts = 1 \
           AND a.attname = 'sku' \
           AND NOT a.attisdropped",
        "the unique index covering products.sku",
        "duplicate SKUs split inventory across indistinguishable products",
    )
    .await;

    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_index i \
         JOIN pg_class tbl ON tbl.oid = i.indrelid \
         JOIN pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'products' \
           AND i.indisunique \
           AND i.indisvalid \
           AND i.indnkeyatts = 1 \
           AND a.attname = 'barcode' \
           AND NOT a.attisdropped",
        "the unique index covering products.barcode",
        "duplicate barcodes make POS scanner lookups ambiguous",
    )
    .await;

    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_index i \
         JOIN pg_class idx ON idx.oid = i.indexrelid \
         JOIN pg_class tbl ON tbl.oid = i.indrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'categories' \
           AND idx.relname = 'categories_name_unique' \
           AND i.indisunique \
           AND i.indisvalid",
        "the unique index categories_name_unique on categories",
        "duplicate category names make filtering and reactivation ambiguous",
    )
    .await;

    // 5. An append-only trigger on `stock_movements` and a foreign key to
    //    `products` with ON DELETE RESTRICT. The trigger must cover UPDATE and
    //    DELETE separately and be enabled: a trigger that fires on only one of
    //    them, or a disabled one, leaves the other half of the history
    //    rewritable while an `(tgtype & (8 | 16)) <> 0` check stays green.
    //    tgtype bits: 8 = DELETE, 16 = UPDATE; tgenabled 'D' means disabled.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_trigger t \
         JOIN pg_class tbl ON tbl.oid = t.tgrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'stock_movements' \
           AND NOT t.tgisinternal \
           AND t.tgenabled <> 'D' \
           AND (t.tgtype & 16) <> 0",
        "an enabled stock_movements trigger that fires on UPDATE",
        "stock movement history can be edited after the fact",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_trigger t \
         JOIN pg_class tbl ON tbl.oid = t.tgrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'stock_movements' \
           AND NOT t.tgisinternal \
           AND t.tgenabled <> 'D' \
           AND (t.tgtype & 8) <> 0",
        "an enabled stock_movements trigger that fires on DELETE",
        "stock movement history can be erased",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_constraint c \
         JOIN pg_class src ON src.oid = c.conrelid \
         JOIN pg_class tgt ON tgt.oid = c.confrelid \
         WHERE src.relnamespace = 'public'::regnamespace \
           AND tgt.relnamespace = 'public'::regnamespace \
           AND c.contype = 'f' \
           AND src.relname = 'stock_movements' \
           AND tgt.relname = 'products' \
           AND c.confdeltype = 'r'",
        "the foreign key from stock_movements to products with ON DELETE RESTRICT",
        "deleting a product cascades through or orphans its stock movements",
    )
    .await;

    // 6. All four unified double-entry ledger tables carry enabled append-only
    //    triggers covering UPDATE and DELETE separately; without them financial
    //    history can be rewritten or erased after the fact.
    for table in [
        "ledger_accounts",
        "journal_entries",
        "journal_lines",
        "ledger_allocations",
    ] {
        let count: i64 = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) \
             FROM pg_trigger t \
             JOIN pg_class tbl ON tbl.oid = t.tgrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND NOT t.tgisinternal \
               AND t.tgenabled <> 'D' \
               AND (t.tgtype & 16) <> 0",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing an enabled {table} trigger that fires on UPDATE"
        );

        let count: i64 = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) \
             FROM pg_trigger t \
             JOIN pg_class tbl ON tbl.oid = t.tgrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND NOT t.tgisinternal \
               AND t.tgenabled <> 'D' \
               AND (t.tgtype & 8) <> 0",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing an enabled {table} trigger that fires on DELETE"
        );
    }

    // 7. `journal_lines` carries a DEFERRABLE INITIALLY DEFERRED constraint
    //    trigger enforcing balanced double-entry journal postings at COMMIT.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_trigger t \
         JOIN pg_class tbl ON tbl.oid = t.tgrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'journal_lines' \
           AND NOT t.tgisinternal \
           AND t.tgenabled <> 'D' \
           AND t.tgconstraint <> 0 \
           AND t.tgdeferrable \
           AND t.tginitdeferred",
        "a DEFERRABLE INITIALLY DEFERRED constraint trigger on journal_lines",
        "unbalanced journal entries or incomplete refunds can commit to the ledger",
    )
    .await;

    // 8. Derived ledger balance views exist as single sources of truth.
    for view in ["ledger_party_balances", "ledger_wallet_balances"] {
        let count: i64 = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) \
             FROM pg_class c \
             WHERE c.relnamespace = 'public'::regnamespace \
               AND c.relname = $1 \
               AND c.relkind = 'v'",
        )
        .bind(view)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(count > 0, "baseline schema is missing view {view}");
    }

    // 9. Every financial entity table (`wallets`, `customers`, `suppliers`)
    //    references `ledger_accounts(id)` with ON DELETE RESTRICT.
    for entity_table in ["wallets", "customers", "suppliers"] {
        let count: i64 = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class src ON src.oid = c.conrelid \
             JOIN pg_class tgt ON tgt.oid = c.confrelid \
             JOIN pg_attribute sc \
               ON sc.attrelid = c.conrelid AND sc.attnum = (c.conkey)[1] \
             JOIN pg_attribute tc \
               ON tc.attrelid = c.confrelid AND tc.attnum = (c.confkey)[1] \
             WHERE src.relnamespace = 'public'::regnamespace \
               AND tgt.relnamespace = 'public'::regnamespace \
               AND c.contype = 'f' \
               AND c.confdeltype = 'r' \
               AND src.relname = $1 \
               AND tgt.relname = 'ledger_accounts' \
               AND sc.attname = 'ledger_account_id' \
               AND tc.attname = 'id'",
        )
        .bind(entity_table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing ON DELETE RESTRICT FK from {entity_table}.ledger_account_id to ledger_accounts.id"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_stock_movement_document_sources(pool: sqlx::PgPool) {
    // 1. Four nullable uuid document FK columns.
    for column in [
        "sale_id",
        "purchase_id",
        "credit_note_id",
        "purchase_return_id",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_attribute a \
             JOIN pg_class tbl ON tbl.oid = a.attrelid \
             JOIN pg_type t ON t.oid = a.atttypid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = 'stock_movements' \
               AND a.attname = $1 \
               AND NOT a.attisdropped \
               AND NOT a.attnotnull \
               AND t.typname = 'uuid'",
        )
        .bind(column)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing nullable uuid stock_movements.{column}"
        );
    }

    // 2. Four ON DELETE RESTRICT FKs to the source document tables.
    for (column, target) in [
        ("sale_id", "sales"),
        ("purchase_id", "purchases"),
        ("credit_note_id", "credit_notes"),
        ("purchase_return_id", "purchase_returns"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class src ON src.oid = c.conrelid \
             JOIN pg_class tgt ON tgt.oid = c.confrelid \
             JOIN pg_attribute sc \
               ON sc.attrelid = c.conrelid AND sc.attnum = (c.conkey)[1] \
             JOIN pg_attribute tc \
               ON tc.attrelid = c.confrelid AND tc.attnum = (c.confkey)[1] \
             WHERE src.relnamespace = 'public'::regnamespace \
               AND tgt.relnamespace = 'public'::regnamespace \
               AND c.contype = 'f' \
               AND c.confdeltype = 'r' \
               AND array_length(c.conkey, 1) = 1 \
               AND array_length(c.confkey, 1) = 1 \
               AND src.relname = 'stock_movements' \
               AND tgt.relname = $2 \
               AND sc.attname = $1 \
               AND tc.attname = 'id'",
        )
        .bind(column)
        .bind(target)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing ON DELETE RESTRICT FK stock_movements.{column} -> {target}.id"
        );
    }

    // 3. Both CHECK constraints are present with the expected names.
    for constraint in [
        "stock_movements_single_source",
        "stock_movements_source_matches_reason",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = 'stock_movements' \
               AND c.contype = 'c' \
               AND c.conname = $1",
        )
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing CHECK constraint {constraint} on stock_movements"
        );
    }

    // 4. Four partial btree indexes on the nullable source columns.
    for (index, column) in [
        ("stock_movements_sale_id_idx", "sale_id"),
        ("stock_movements_purchase_id_idx", "purchase_id"),
        ("stock_movements_credit_note_id_idx", "credit_note_id"),
        (
            "stock_movements_purchase_return_id_idx",
            "purchase_return_id",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_index i \
             JOIN pg_class tbl ON tbl.oid = i.indrelid \
             JOIN pg_class idx ON idx.oid = i.indexrelid \
             JOIN pg_am am ON am.oid = idx.relam \
             JOIN pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = 'stock_movements' \
               AND idx.relname = $1 \
               AND i.indisvalid \
               AND i.indpred IS NOT NULL \
               AND i.indnkeyatts = 1 \
               AND am.amname = 'btree' \
               AND a.attname = $2 \
               AND NOT a.attisdropped",
        )
        .bind(index)
        .bind(column)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing partial btree index {index} on stock_movements({column})"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_journal_entry_document_sources(pool: sqlx::PgPool) {
    // 1. Untyped polymorphic source columns and their legacy constraints are gone.
    let stale_columns: i64 = sqlx::query_scalar(
        "SELECT count(*) \
         FROM pg_attribute a \
         JOIN pg_class tbl ON tbl.oid = a.attrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'journal_entries' \
           AND a.attname IN ('source_type', 'source_id') \
           AND NOT a.attisdropped",
    )
    .fetch_one(&pool)
    .await
    .expect("catalog introspection query must run");
    assert_eq!(
        stale_columns, 0,
        "baseline schema still carries journal_entries.source_type/source_id"
    );

    let stale_constraints: i64 = sqlx::query_scalar(
        "SELECT count(*) \
         FROM pg_constraint c \
         JOIN pg_class tbl ON tbl.oid = c.conrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'journal_entries' \
           AND c.conname IN ('journal_entries_source_pair', 'journal_entries_source_type_valid')",
    )
    .fetch_one(&pool)
    .await
    .expect("catalog introspection query must run");
    assert_eq!(
        stale_constraints, 0,
        "baseline schema still carries legacy journal_entries source constraints"
    );

    let stale_index: i64 = sqlx::query_scalar(
        "SELECT count(*) \
         FROM pg_class idx \
         WHERE idx.relnamespace = 'public'::regnamespace \
           AND idx.relkind = 'i' \
           AND idx.relname = 'journal_entries_one_per_source'",
    )
    .fetch_one(&pool)
    .await
    .expect("catalog introspection query must run");
    assert_eq!(
        stale_index, 0,
        "baseline schema still carries the legacy journal_entries_one_per_source index"
    );

    // 2. Four nullable uuid document FK columns.
    for column in [
        "sale_id",
        "purchase_id",
        "credit_note_id",
        "purchase_return_id",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_attribute a \
             JOIN pg_class tbl ON tbl.oid = a.attrelid \
             JOIN pg_type t ON t.oid = a.atttypid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = 'journal_entries' \
               AND a.attname = $1 \
               AND NOT a.attisdropped \
               AND NOT a.attnotnull \
               AND t.typname = 'uuid'",
        )
        .bind(column)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing nullable uuid journal_entries.{column}"
        );
    }

    // 3. Four ON DELETE RESTRICT FKs to the source document tables.
    for (column, target) in [
        ("sale_id", "sales"),
        ("purchase_id", "purchases"),
        ("credit_note_id", "credit_notes"),
        ("purchase_return_id", "purchase_returns"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class src ON src.oid = c.conrelid \
             JOIN pg_class tgt ON tgt.oid = c.confrelid \
             JOIN pg_attribute sc \
               ON sc.attrelid = c.conrelid AND sc.attnum = (c.conkey)[1] \
             JOIN pg_attribute tc \
               ON tc.attrelid = c.confrelid AND tc.attnum = (c.confkey)[1] \
             WHERE src.relnamespace = 'public'::regnamespace \
               AND tgt.relnamespace = 'public'::regnamespace \
               AND c.contype = 'f' \
               AND c.confdeltype = 'r' \
               AND array_length(c.conkey, 1) = 1 \
               AND array_length(c.confkey, 1) = 1 \
               AND src.relname = 'journal_entries' \
               AND tgt.relname = $2 \
               AND sc.attname = $1 \
               AND tc.attname = 'id'",
        )
        .bind(column)
        .bind(target)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing ON DELETE RESTRICT FK journal_entries.{column} -> {target}.id"
        );
    }

    // 4. Both CHECK constraints are present with the expected names.
    for constraint in [
        "journal_entries_single_source",
        "journal_entries_source_matches_type",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = 'journal_entries' \
               AND c.contype = 'c' \
               AND c.conname = $1",
        )
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing CHECK constraint {constraint} on journal_entries"
        );
    }

    // 5. Four partial unique btree indexes on the nullable source columns.
    for (index, column) in [
        ("journal_entries_one_per_sale", "sale_id"),
        ("journal_entries_one_per_purchase", "purchase_id"),
        ("journal_entries_one_per_credit_note", "credit_note_id"),
        (
            "journal_entries_one_per_purchase_return",
            "purchase_return_id",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_index i \
             JOIN pg_class tbl ON tbl.oid = i.indrelid \
             JOIN pg_class idx ON idx.oid = i.indexrelid \
             JOIN pg_am am ON am.oid = idx.relam \
             JOIN pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = 'journal_entries' \
               AND idx.relname = $1 \
               AND i.indisvalid \
               AND i.indisunique \
               AND i.indpred IS NOT NULL \
               AND i.indnkeyatts = 1 \
               AND am.amname = 'btree' \
               AND a.attname = $2 \
               AND NOT a.attisdropped",
        )
        .bind(index)
        .bind(column)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing partial unique btree index {index} on journal_entries({column})"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_drops_journal_line_document_id(pool: sqlx::PgPool) {
    // The untyped polymorphic document link is gone; journal lines carry no
    // document id of their own, and document links live on journal_entries.
    let stale_column: i64 = sqlx::query_scalar(
        "SELECT count(*) \
         FROM pg_attribute a \
         JOIN pg_class tbl ON tbl.oid = a.attrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'journal_lines' \
           AND a.attname = 'document_id' \
           AND NOT a.attisdropped",
    )
    .fetch_one(&pool)
    .await
    .expect("catalog introspection query must run");
    assert_eq!(
        stale_column, 0,
        "baseline schema still carries journal_lines.document_id"
    );

    let stale_index: i64 = sqlx::query_scalar(
        "SELECT count(*) \
         FROM pg_class idx \
         WHERE idx.relnamespace = 'public'::regnamespace \
           AND idx.relkind = 'i' \
           AND idx.relname = 'journal_lines_document_id_idx'",
    )
    .fetch_one(&pool)
    .await
    .expect("catalog introspection query must run");
    assert_eq!(
        stale_index, 0,
        "baseline schema still carries the journal_lines_document_id_idx index"
    );
}

#[sqlx::test]
async fn baseline_schema_enforces_line_item_and_actor_integrity(pool: sqlx::PgPool) {
    // 1. `product_groups.share_price` is the consolidated 0002 column: a
    //    non-null boolean defaulting to false with its original comment.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM information_schema.columns \
         WHERE table_schema = 'public' \
           AND table_name = 'product_groups' \
           AND column_name = 'share_price' \
           AND data_type = 'boolean' \
           AND is_nullable = 'NO' \
           AND column_default = 'false'",
        "product_groups.share_price boolean NOT NULL DEFAULT false",
        "group-wide shared sale price propagation has nowhere to be stored",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_attribute a \
         JOIN pg_class tbl ON tbl.oid = a.attrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'product_groups' \
           AND a.attname = 'share_price' \
           AND NOT a.attisdropped \
           AND col_description(tbl.oid, a.attnum) = 'When true every member of the group carries one sale price. Enforced by propagation to all members, inactive ones included; the shared price itself is never stored on the group.'",
        "the preserved product_groups.share_price column comment",
        "the consolidated column loses its documented contract",
    )
    .await;

    // 2. The composite unique keys that let composite item FKs name a line
    //    item unambiguously, and the per-credit-note/per-return uniqueness
    //    that replaces the old per-product keys.
    let unique_keys: [(&str, &str); 6] = [
        ("sale_items", "sale_id,id,product_id"),
        ("credit_notes", "id,sale_id"),
        ("purchase_items", "purchase_id,id,product_id"),
        ("purchase_returns", "id,purchase_id"),
        ("credit_note_items", "credit_note_id,sale_item_id"),
        (
            "purchase_return_items",
            "purchase_return_id,purchase_item_id",
        ),
    ];
    for (table, columns) in unique_keys {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'u' \
               AND (SELECT string_agg(a.attname::text, ',' ORDER BY k.ord) \
                    FROM unnest(c.conkey) WITH ORDINALITY AS k(attnum, ord) \
                    JOIN pg_attribute a \
                      ON a.attrelid = c.conrelid AND a.attnum = k.attnum) = $2",
        )
        .bind(table)
        .bind(columns)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing UNIQUE ({columns}) on {table}"
        );
    }
    for (table, columns) in [
        ("credit_note_items", "credit_note_id,product_id"),
        ("purchase_return_items", "purchase_return_id,product_id"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'u' \
               AND (SELECT string_agg(a.attname::text, ',' ORDER BY k.ord) \
                    FROM unnest(c.conkey) WITH ORDINALITY AS k(attnum, ord) \
                    JOIN pg_attribute a \
                      ON a.attrelid = c.conrelid AND a.attnum = k.attnum) = $2",
        )
        .bind(table)
        .bind(columns)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert_eq!(
            count, 0,
            "baseline schema must not keep the old UNIQUE ({columns}) on {table}"
        );
    }

    // 3. Composite line-item FKs: a credit-note or purchase-return line must
    //    belong to the note/return's own sale or purchase and match the exact
    //    original line item (same document, line ID, and product).
    let composite_fks: [(&str, &str, &str, &str); 4] = [
        (
            "credit_note_items",
            "credit_note_id,sale_id",
            "credit_notes",
            "id,sale_id",
        ),
        (
            "credit_note_items",
            "sale_id,sale_item_id,product_id",
            "sale_items",
            "sale_id,id,product_id",
        ),
        (
            "purchase_return_items",
            "purchase_return_id,purchase_id",
            "purchase_returns",
            "id,purchase_id",
        ),
        (
            "purchase_return_items",
            "purchase_id,purchase_item_id,product_id",
            "purchase_items",
            "purchase_id,id,product_id",
        ),
    ];
    for (src_table, src_columns, tgt_table, tgt_columns) in composite_fks {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class src ON src.oid = c.conrelid \
             JOIN pg_class tgt ON tgt.oid = c.confrelid \
             WHERE src.relnamespace = 'public'::regnamespace \
               AND tgt.relnamespace = 'public'::regnamespace \
               AND c.contype = 'f' \
               AND c.confdeltype = 'r' \
               AND src.relname = $1 \
               AND tgt.relname = $2 \
               AND (SELECT string_agg(a.attname::text, ',' ORDER BY k.ord) \
                    FROM unnest(c.conkey) WITH ORDINALITY AS k(attnum, ord) \
                    JOIN pg_attribute a \
                      ON a.attrelid = c.conrelid AND a.attnum = k.attnum) = $3 \
               AND (SELECT string_agg(a.attname::text, ',' ORDER BY k.ord) \
                    FROM unnest(c.confkey) WITH ORDINALITY AS k(attnum, ord) \
                    JOIN pg_attribute a \
                      ON a.attrelid = c.confrelid AND a.attnum = k.attnum) = $4",
        )
        .bind(src_table)
        .bind(tgt_table)
        .bind(src_columns)
        .bind(tgt_columns)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing composite FK {src_table}({src_columns}) -> {tgt_table}({tgt_columns}) ON DELETE RESTRICT"
        );
    }
    for (src_table, tgt_table, src_column) in [
        ("credit_note_items", "credit_notes", "credit_note_id"),
        (
            "purchase_return_items",
            "purchase_returns",
            "purchase_return_id",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class src ON src.oid = c.conrelid \
             JOIN pg_class tgt ON tgt.oid = c.confrelid \
             JOIN pg_attribute sc \
               ON sc.attrelid = c.conrelid AND sc.attnum = (c.conkey)[1] \
             WHERE src.relnamespace = 'public'::regnamespace \
               AND tgt.relnamespace = 'public'::regnamespace \
               AND c.contype = 'f' \
               AND src.relname = $1 \
               AND tgt.relname = $2 \
               AND array_length(c.conkey, 1) = 1 \
               AND sc.attname = $3",
        )
        .bind(src_table)
        .bind(tgt_table)
        .bind(src_column)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert_eq!(
            count, 0,
            "baseline schema must not keep the single-column FK {src_table}.{src_column} -> {tgt_table}.id"
        );
    }

    // 4. Deferred constraint triggers on the item tables enforce the cumulative
    //    quantity ceiling and frozen unit price/unit cost at COMMIT.
    for table in ["credit_note_items", "purchase_return_items"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_trigger t \
             JOIN pg_class tbl ON tbl.oid = t.tgrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND NOT t.tgisinternal \
               AND t.tgenabled <> 'D' \
               AND t.tgconstraint <> 0 \
               AND t.tgdeferrable \
               AND t.tginitdeferred \
               AND (t.tgtype & 4) <> 0",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing a DEFERRABLE INITIALLY DEFERRED INSERT constraint trigger on {table}"
        );
    }

    // 5. Per-line btree lookup indexes back the cumulative quantity ceiling
    //    checks and composite FK lookups on the credit note and purchase return
    //    line children.
    for (table, column) in [
        ("credit_note_items", "sale_item_id"),
        ("purchase_return_items", "purchase_item_id"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_index i \
             JOIN pg_class tbl ON tbl.oid = i.indrelid \
             JOIN pg_class idx ON idx.oid = i.indexrelid \
             JOIN pg_am am ON am.oid = idx.relam \
             JOIN pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND i.indisvalid \
               AND i.indnkeyatts = 1 \
               AND am.amname = 'btree' \
               AND a.attname = $2 \
               AND NOT a.attisdropped",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing a btree lookup index on {table}({column})"
        );
    }

    // 6. Every operational and ledger actor column references users(id) with
    //    ON DELETE RESTRICT, so actors cannot dangle or be erased from history.
    let actor_columns: [(&str, &str); 8] = [
        ("sales", "created_by"),
        ("sales", "completed_by"),
        ("purchases", "created_by"),
        ("purchases", "completed_by"),
        ("credit_notes", "created_by"),
        ("purchase_returns", "created_by"),
        ("stock_movements", "created_by"),
        ("journal_entries", "created_by"),
    ];
    for (table, column) in actor_columns {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class src ON src.oid = c.conrelid \
             JOIN pg_class tgt ON tgt.oid = c.confrelid \
             JOIN pg_attribute sc \
               ON sc.attrelid = c.conrelid AND sc.attnum = (c.conkey)[1] \
             JOIN pg_attribute tc \
               ON tc.attrelid = c.confrelid AND tc.attnum = (c.confkey)[1] \
             WHERE src.relnamespace = 'public'::regnamespace \
               AND tgt.relnamespace = 'public'::regnamespace \
               AND c.contype = 'f' \
               AND c.confdeltype = 'r' \
               AND array_length(c.conkey, 1) = 1 \
               AND array_length(c.confkey, 1) = 1 \
               AND src.relname = $1 \
               AND tgt.relname = 'users' \
               AND sc.attname = $2 \
               AND tc.attname = 'id'",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing ON DELETE RESTRICT FK {table}.{column} -> users.id"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_sale_snapshots(pool: sqlx::PgPool) {
    // 1. Snapshot columns and their nullability: customer_tax_id is optional
    //    (anonymous sales and customers without a tax ID), sku is optional,
    //    while product_name and unit_code are mandatory on every sale line.
    for (table, column, data_type, nullable) in [
        ("sales", "customer_tax_id", "text", "YES"),
        ("sale_items", "product_name", "text", "NO"),
        ("sale_items", "sku", "text", "YES"),
        ("sale_items", "unit_code", "text", "NO"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM information_schema.columns \
             WHERE table_schema = 'public' \
               AND table_name = $1 \
               AND column_name = $2 \
               AND data_type = $3 \
               AND is_nullable = $4",
        )
        .bind(table)
        .bind(column)
        .bind(data_type)
        .bind(nullable)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing column {table}.{column} ({data_type}, nullable={nullable})"
        );
    }

    // 2. Five snapshot CHECK constraints exist with their contract names.
    for (table, constraint) in [
        ("sales", "sales_customer_tax_id_needs_its_customer"),
        ("sales", "sales_customer_tax_id_not_blank"),
        ("sale_items", "sale_items_product_name_not_blank"),
        ("sale_items", "sale_items_sku_not_blank"),
        ("sale_items", "sale_items_unit_code_not_blank"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'c' \
               AND c.conname = $2",
        )
        .bind(table)
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing CHECK constraint {constraint} on {table}"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_purchase_snapshots(pool: sqlx::PgPool) {
    // 1. Snapshot columns and their nullability: supplier_tax_id is optional
    //    (suppliers without a tax ID), sku is optional, while product_name and
    //    unit_code are mandatory on every purchase line.
    for (table, column, data_type, nullable) in [
        ("purchases", "supplier_tax_id", "text", "YES"),
        ("purchase_items", "product_name", "text", "NO"),
        ("purchase_items", "sku", "text", "YES"),
        ("purchase_items", "unit_code", "text", "NO"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM information_schema.columns \
             WHERE table_schema = 'public' \
               AND table_name = $1 \
               AND column_name = $2 \
               AND data_type = $3 \
               AND is_nullable = $4",
        )
        .bind(table)
        .bind(column)
        .bind(data_type)
        .bind(nullable)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing column {table}.{column} ({data_type}, nullable={nullable})"
        );
    }

    // 2. Five snapshot CHECK constraints exist with their contract names.
    for (table, constraint) in [
        ("purchases", "purchases_supplier_tax_id_needs_its_supplier"),
        ("purchases", "purchases_supplier_tax_id_not_blank"),
        ("purchase_items", "purchase_items_product_name_not_blank"),
        ("purchase_items", "purchase_items_sku_not_blank"),
        ("purchase_items", "purchase_items_unit_code_not_blank"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'c' \
               AND c.conname = $2",
        )
        .bind(table)
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing CHECK constraint {constraint} on {table}"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_return_snapshots(pool: sqlx::PgPool) {
    // 1. Return line snapshots carry the same mandatory/optional shape as
    //    their parent sale/purchase lines: product_name and unit_code are
    //    NOT NULL, while sku stays nullable.
    for (table, column, data_type, nullable) in [
        ("credit_note_items", "product_name", "text", "NO"),
        ("credit_note_items", "sku", "text", "YES"),
        ("credit_note_items", "unit_code", "text", "NO"),
        ("purchase_return_items", "product_name", "text", "NO"),
        ("purchase_return_items", "sku", "text", "YES"),
        ("purchase_return_items", "unit_code", "text", "NO"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM information_schema.columns \
             WHERE table_schema = 'public' \
               AND table_name = $1 \
               AND column_name = $2 \
               AND data_type = $3 \
               AND is_nullable = $4",
        )
        .bind(table)
        .bind(column)
        .bind(data_type)
        .bind(nullable)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing column {table}.{column} ({data_type}, nullable={nullable})"
        );
    }

    // 2. Six return snapshot CHECK constraints exist with their contract names.
    for (table, constraint) in [
        (
            "credit_note_items",
            "credit_note_items_product_name_not_blank",
        ),
        ("credit_note_items", "credit_note_items_sku_not_blank"),
        ("credit_note_items", "credit_note_items_unit_code_not_blank"),
        (
            "purchase_return_items",
            "purchase_return_items_product_name_not_blank",
        ),
        (
            "purchase_return_items",
            "purchase_return_items_sku_not_blank",
        ),
        (
            "purchase_return_items",
            "purchase_return_items_unit_code_not_blank",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'c' \
               AND c.conname = $2",
        )
        .bind(table)
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing CHECK constraint {constraint} on {table}"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_completion_idempotency_keys(pool: sqlx::PgPool) {
    // 1. Both document headers carry a nullable idempotency key.
    for (table, column, data_type, nullable) in [
        ("sales", "idempotency_key", "text", "YES"),
        ("purchases", "idempotency_key", "text", "YES"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM information_schema.columns \
             WHERE table_schema = 'public' \
               AND table_name = $1 \
               AND column_name = $2 \
               AND data_type = $3 \
               AND is_nullable = $4",
        )
        .bind(table)
        .bind(column)
        .bind(data_type)
        .bind(nullable)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing column {table}.{column} ({data_type}, nullable={nullable})"
        );
    }

    // 2. Four CHECK constraints pin non-blank keys and completed-only storage.
    for (table, constraint) in [
        ("sales", "sales_idempotency_key_not_blank"),
        ("sales", "sales_idempotency_key_only_when_completed"),
        ("purchases", "purchases_idempotency_key_not_blank"),
        ("purchases", "purchases_idempotency_key_only_when_completed"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'c' \
               AND c.conname = $2",
        )
        .bind(table)
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing CHECK constraint {constraint} on {table}"
        );
    }

    // 3. Partial unique indexes make every non-null key unique per document
    //    table while allowing any number of NULL keys.
    for (table, index) in [
        ("sales", "sales_idempotency_key_unique"),
        ("purchases", "purchases_idempotency_key_unique"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_index i \
             JOIN pg_class tbl ON tbl.oid = i.indrelid \
             JOIN pg_class idx ON idx.oid = i.indexrelid \
             JOIN pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND idx.relname = $2 \
               AND i.indisunique \
               AND i.indisvalid \
               AND i.indpred IS NOT NULL \
               AND i.indnkeyatts = 1 \
               AND a.attname = 'idempotency_key' \
               AND NOT a.attisdropped",
        )
        .bind(table)
        .bind(index)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing the partial unique index {index} on {table}.idempotency_key"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_status_text_and_draft_cascade(pool: sqlx::PgPool) {
    // 1. Legacy Postgres ENUM types `sale_status` and `purchase_status` must not exist.
    for enum_name in ["sale_status", "purchase_status"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_type t \
             WHERE t.typnamespace = 'public'::regnamespace \
               AND t.typname = $1",
        )
        .bind(enum_name)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert_eq!(
            count, 0,
            "baseline schema must not define legacy enum type public.{enum_name}"
        );
    }

    // 2. Both `sales.status` and `purchases.status` are NOT NULL `text` columns
    //    defaulted to `'draft'::text`.
    for table in ["sales", "purchases"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM information_schema.columns \
             WHERE table_schema = 'public' \
               AND table_name = $1 \
               AND column_name = 'status' \
               AND data_type = 'text' \
               AND is_nullable = 'NO' \
               AND column_default = '''draft''::text'",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema must declare {table}.status as text DEFAULT 'draft'::text NOT NULL"
        );
    }

    // 3. Explicit CHECK constraints pin the allowed statuses to ('draft', 'completed').
    for (table, constraint) in [
        ("sales", "sales_status_valid"),
        ("purchases", "purchases_status_valid"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'c' \
               AND c.conname = $2",
        )
        .bind(table)
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing CHECK constraint {constraint} on {table}"
        );
    }

    // 4. Line-item parent FKs use ON DELETE CASCADE (`confdeltype = 'c'`) so
    //    physically deleting a draft cascades its items while BEFORE DELETE
    //    triggers still reject deleting any completed document.
    for (table, fk_name) in [
        ("sale_items", "sale_items_sale_id_fkey"),
        ("purchase_items", "purchase_items_purchase_id_fkey"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'f' \
               AND c.conname = $2 \
               AND c.confdeltype = 'c'",
        )
        .bind(table)
        .bind(fk_name)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema must declare {fk_name} on {table} with ON DELETE CASCADE"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_document_numbers(pool: sqlx::PgPool) {
    // 1. Both document headers carry a nullable bigint doc_number column.
    for table in ["sales", "purchases"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM information_schema.columns \
             WHERE table_schema = 'public' \
               AND table_name = $1 \
               AND column_name = 'doc_number' \
               AND data_type = 'bigint' \
               AND is_nullable = 'YES'",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing nullable bigint column {table}.doc_number"
        );
    }

    // 2. Both dedicated bigint sequences exist, start at 1, increment by 1,
    //    and are owned by their respective doc_number column.
    for (table, seq_name) in [
        ("sales", "sales_doc_number_seq"),
        ("purchases", "purchases_doc_number_seq"),
    ] {
        let seq_count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_sequences \
             WHERE schemaname = 'public' \
               AND sequencename = $1 \
               AND data_type = 'bigint'::regtype \
               AND start_value = 1 \
               AND increment_by = 1",
        )
        .bind(seq_name)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            seq_count > 0,
            "baseline schema is missing sequence public.{seq_name} (bigint, start 1, increment 1)"
        );

        let owned_count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_depend d \
             JOIN pg_class seq ON seq.oid = d.objid \
             JOIN pg_class tbl ON tbl.oid = d.refobjid \
             JOIN pg_attribute a ON a.attrelid = tbl.oid AND a.attnum = d.refobjsubid \
             WHERE seq.relnamespace = 'public'::regnamespace \
               AND seq.relname = $1 \
               AND tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $2 \
               AND a.attname = 'doc_number' \
               AND d.deptype = 'a'",
        )
        .bind(seq_name)
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            owned_count > 0,
            "sequence public.{seq_name} must be owned by public.{table}.doc_number"
        );
    }

    // 3. Four CHECK constraints pin status coupling and positivity.
    for (table, constraint) in [
        ("sales", "sales_doc_number_matches_status"),
        ("sales", "sales_doc_number_positive"),
        ("purchases", "purchases_doc_number_matches_status"),
        ("purchases", "purchases_doc_number_positive"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'c' \
               AND c.conname = $2",
        )
        .bind(table)
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing CHECK constraint {constraint} on {table}"
        );
    }

    // 4. Partial unique indexes enforce uniqueness for non-null doc_number values
    //    on sales and purchases.
    for (table, index) in [
        ("sales", "sales_doc_number_unique"),
        ("purchases", "purchases_doc_number_unique"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_index i \
             JOIN pg_class tbl ON tbl.oid = i.indrelid \
             JOIN pg_class idx ON idx.oid = i.indexrelid \
             JOIN pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = (i.indkey)[0] \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND idx.relname = $2 \
               AND i.indisunique \
               AND i.indisvalid \
               AND i.indpred IS NOT NULL \
               AND i.indnkeyatts = 1 \
               AND a.attname = 'doc_number' \
               AND NOT a.attisdropped",
        )
        .bind(table)
        .bind(index)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing the partial unique index {index} on {table}.doc_number"
        );
    }

    // 5. Return documents (`credit_notes`, `purchase_returns`) carry a NOT NULL
    //    bigint doc_number defaulted from their dedicated sequence, with positive
    //    CHECK and UNIQUE constraints.
    for (table, seq_name, check_name, unique_name) in [
        (
            "credit_notes",
            "credit_notes_doc_number_seq",
            "credit_notes_doc_number_positive",
            "credit_notes_doc_number_unique",
        ),
        (
            "purchase_returns",
            "purchase_returns_doc_number_seq",
            "purchase_returns_doc_number_positive",
            "purchase_returns_doc_number_unique",
        ),
    ] {
        let col_count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM information_schema.columns \
             WHERE table_schema = 'public' \
               AND table_name = $1 \
               AND column_name = 'doc_number' \
               AND data_type = 'bigint' \
               AND is_nullable = 'NO' \
               AND column_default LIKE ('%nextval%' || $2 || '%')",
        )
        .bind(table)
        .bind(seq_name)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            col_count > 0,
            "baseline schema is missing NOT NULL bigint column {table}.doc_number defaulted from {seq_name}"
        );

        let seq_count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_sequences \
             WHERE schemaname = 'public' \
               AND sequencename = $1 \
               AND data_type = 'bigint'::regtype \
               AND start_value = 1 \
               AND increment_by = 1",
        )
        .bind(seq_name)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            seq_count > 0,
            "baseline schema is missing sequence public.{seq_name} (bigint, start 1, increment 1)"
        );

        let owned_count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_depend d \
             JOIN pg_class seq ON seq.oid = d.objid \
             JOIN pg_class tbl ON tbl.oid = d.refobjid \
             JOIN pg_attribute a ON a.attrelid = tbl.oid AND a.attnum = d.refobjsubid \
             WHERE seq.relnamespace = 'public'::regnamespace \
               AND seq.relname = $1 \
               AND tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $2 \
               AND a.attname = 'doc_number' \
               AND d.deptype = 'a'",
        )
        .bind(seq_name)
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            owned_count > 0,
            "sequence public.{seq_name} must be owned by public.{table}.doc_number"
        );

        let check_count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'c' \
               AND c.conname = $2",
        )
        .bind(table)
        .bind(check_name)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            check_count > 0,
            "baseline schema is missing CHECK constraint {check_name} on {table}"
        );

        let unique_count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.contype = 'u' \
               AND c.conname = $2",
        )
        .bind(table)
        .bind(unique_name)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            unique_count > 0,
            "baseline schema is missing UNIQUE constraint {unique_name} on {table}"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_operational_payments(pool: sqlx::PgPool) {
    // 1. Dedicated bigint sequence owned by public.payments.doc_number.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_sequences \
         WHERE schemaname = 'public' \
           AND sequencename = 'payments_doc_number_seq' \
           AND data_type = 'bigint'::regtype \
           AND start_value = 1 \
           AND increment_by = 1",
        "sequence public.payments_doc_number_seq (bigint, start 1, increment 1)",
        "operational payments lose monotonic human-readable document numbers",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_depend d \
         JOIN pg_class seq ON seq.oid = d.objid \
         JOIN pg_class tbl ON tbl.oid = d.refobjid \
         JOIN pg_attribute a ON a.attrelid = tbl.oid AND a.attnum = d.refobjsubid \
         WHERE seq.relnamespace = 'public'::regnamespace \
           AND seq.relname = 'payments_doc_number_seq' \
           AND tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'payments' \
           AND a.attname = 'doc_number' \
           AND d.deptype = 'a'",
        "payments_doc_number_seq ownership by public.payments.doc_number",
        "sequence lifecycle drifts from public.payments",
    )
    .await;

    // 2. Columns on `payments` and `payment_tenders` with expected types and nullability.
    for (table, column, data_type, is_nullable) in [
        ("payments", "id", "uuid", "NO"),
        ("payments", "doc_number", "bigint", "NO"),
        ("payments", "kind", "text", "NO"),
        ("payments", "direction", "text", "NO"),
        ("payments", "total", "numeric", "NO"),
        ("payments", "journal_entry_id", "uuid", "NO"),
        ("payments", "customer_id", "uuid", "YES"),
        ("payments", "supplier_id", "uuid", "YES"),
        ("payments", "sale_id", "uuid", "YES"),
        ("payments", "purchase_id", "uuid", "YES"),
        ("payments", "credit_note_id", "uuid", "YES"),
        ("payments", "purchase_return_id", "uuid", "YES"),
        ("payments", "note", "text", "YES"),
        ("payments", "created_by", "uuid", "NO"),
        ("payments", "created_at", "timestamp with time zone", "NO"),
        ("payment_tenders", "id", "uuid", "NO"),
        ("payment_tenders", "payment_id", "uuid", "NO"),
        ("payment_tenders", "line_no", "smallint", "NO"),
        ("payment_tenders", "payment_method_id", "uuid", "NO"),
        ("payment_tenders", "wallet_id", "uuid", "NO"),
        ("payment_tenders", "amount", "numeric", "NO"),
        ("payment_tenders", "journal_line_id", "uuid", "NO"),
        ("payment_tenders", "reference_number", "text", "YES"),
        ("payment_tenders", "note", "text", "YES"),
        (
            "payment_tenders",
            "created_at",
            "timestamp with time zone",
            "NO",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM information_schema.columns \
             WHERE table_schema = 'public' \
               AND table_name = $1 \
               AND column_name = $2 \
               AND data_type = $3 \
               AND is_nullable = $4",
        )
        .bind(table)
        .bind(column)
        .bind(data_type)
        .bind(is_nullable)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing {table}.{column} ({data_type}, nullable={is_nullable})"
        );
    }

    // 3. Primary keys, UNIQUE constraints, and CHECK constraints.
    for (table, name, contype) in [
        ("payments", "payments_pkey", "p"),
        ("payments", "payments_doc_number_unique", "u"),
        ("payments", "payments_journal_entry_id_unique", "u"),
        ("payments", "payments_doc_number_positive", "c"),
        ("payments", "payments_kind_valid", "c"),
        ("payments", "payments_direction_valid", "c"),
        ("payments", "payments_total_positive", "c"),
        ("payments", "payments_note_not_blank", "c"),
        ("payments", "payments_single_party", "c"),
        ("payments", "payments_single_document", "c"),
        ("payments", "payments_shape_matches_kind", "c"),
        ("payment_tenders", "payment_tenders_pkey", "p"),
        (
            "payment_tenders",
            "payment_tenders_payment_line_no_unique",
            "u",
        ),
        (
            "payment_tenders",
            "payment_tenders_journal_line_id_unique",
            "u",
        ),
        ("payment_tenders", "payment_tenders_line_no_positive", "c"),
        ("payment_tenders", "payment_tenders_amount_positive", "c"),
        (
            "payment_tenders",
            "payment_tenders_reference_number_not_blank",
            "c",
        ),
        ("payment_tenders", "payment_tenders_note_not_blank", "c"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND c.conname = $2 \
               AND c.contype::text = $3",
        )
        .bind(table)
        .bind(name)
        .bind(contype)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing constraint {name} (type={contype}) on {table}"
        );
    }

    // 4. All foreign keys enforce ON DELETE RESTRICT.
    for (table, column, target) in [
        ("payments", "journal_entry_id", "journal_entries"),
        ("payments", "customer_id", "customers"),
        ("payments", "supplier_id", "suppliers"),
        ("payments", "sale_id", "sales"),
        ("payments", "purchase_id", "purchases"),
        ("payments", "credit_note_id", "credit_notes"),
        ("payments", "purchase_return_id", "purchase_returns"),
        ("payments", "created_by", "users"),
        ("payment_tenders", "payment_id", "payments"),
        ("payment_tenders", "payment_method_id", "payment_methods"),
        ("payment_tenders", "wallet_id", "wallets"),
        ("payment_tenders", "journal_line_id", "journal_lines"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class src ON src.oid = c.conrelid \
             JOIN pg_class tgt ON tgt.oid = c.confrelid \
             JOIN pg_attribute sc \
               ON sc.attrelid = c.conrelid AND sc.attnum = (c.conkey)[1] \
             JOIN pg_attribute tc \
               ON tc.attrelid = c.confrelid AND tc.attnum = (c.confkey)[1] \
             WHERE src.relnamespace = 'public'::regnamespace \
               AND tgt.relnamespace = 'public'::regnamespace \
               AND c.contype = 'f' \
               AND c.confdeltype = 'r' \
               AND array_length(c.conkey, 1) = 1 \
               AND array_length(c.confkey, 1) = 1 \
               AND src.relname = $1 \
               AND sc.attname = $2 \
               AND tgt.relname = $3 \
               AND tc.attname = 'id'",
        )
        .bind(table)
        .bind(column)
        .bind(target)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing ON DELETE RESTRICT FK {table}.{column} -> {target}.id"
        );
    }

    // 5. Operational lookup and partial unique indexes exist and are valid.
    for (table, index, is_unique, is_partial) in [
        ("payments", "payments_created_at_id_idx", false, false),
        ("payments", "payments_kind_created_at_idx", false, false),
        ("payments", "payments_customer_id_idx", false, true),
        ("payments", "payments_supplier_id_idx", false, true),
        ("payments", "payments_one_per_sale", true, true),
        ("payments", "payments_one_per_purchase", true, true),
        ("payments", "payments_one_per_credit_note", true, true),
        ("payments", "payments_one_per_purchase_return", true, true),
        (
            "payment_tenders",
            "payment_tenders_wallet_id_idx",
            false,
            false,
        ),
        (
            "payment_tenders",
            "payment_tenders_payment_method_id_idx",
            false,
            false,
        ),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_index i \
             JOIN pg_class tbl ON tbl.oid = i.indrelid \
             JOIN pg_class idx ON idx.oid = i.indexrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND idx.relname = $2 \
               AND i.indisvalid \
               AND i.indisunique = $3 \
               AND (i.indpred IS NOT NULL) = $4",
        )
        .bind(table)
        .bind(index)
        .bind(is_unique)
        .bind(is_partial)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing index {index} on {table} (unique={is_unique}, partial={is_partial})"
        );
    }

    // 6. Append-only (UPDATE + DELETE), BEFORE INSERT validation, and DEFERRABLE
    //    INITIALLY DEFERRED consistency triggers exist and are enabled on both tables.
    for table in ["payments", "payment_tenders"] {
        for (bit, event) in [(16_i16, "UPDATE"), (8_i16, "DELETE")] {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) \
                 FROM pg_trigger t \
                 JOIN pg_class tbl ON tbl.oid = t.tgrelid \
                 WHERE tbl.relnamespace = 'public'::regnamespace \
                   AND tbl.relname = $1 \
                   AND NOT t.tgisinternal \
                   AND t.tgenabled <> 'D' \
                   AND (t.tgtype & $2) <> 0",
            )
            .bind(table)
            .bind(bit)
            .fetch_one(&pool)
            .await
            .expect("catalog introspection query must run");
            assert!(
                count > 0,
                "baseline schema is missing an enabled {table} trigger covering {event}"
            );
        }

        // BEFORE INSERT validation trigger: tgtype bits 2 (BEFORE) | 4 (INSERT).
        let before_insert: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_trigger t \
             JOIN pg_class tbl ON tbl.oid = t.tgrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND NOT t.tgisinternal \
               AND t.tgenabled <> 'D' \
               AND (t.tgtype & 2) <> 0 \
               AND (t.tgtype & 4) <> 0",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            before_insert > 0,
            "baseline schema is missing an enabled BEFORE INSERT validation trigger on {table}"
        );

        let deferred_constraint: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_trigger t \
             JOIN pg_class tbl ON tbl.oid = t.tgrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND NOT t.tgisinternal \
               AND t.tgenabled <> 'D' \
               AND t.tgconstraint <> 0 \
               AND t.tgdeferrable \
               AND t.tginitdeferred",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            deferred_constraint > 0,
            "baseline schema is missing an enabled DEFERRABLE INITIALLY DEFERRED constraint trigger on {table}"
        );
    }
}

#[sqlx::test]
async fn baseline_schema_enforces_payroll_ledger_objects(pool: PgPool) {
    for (type_name, label) in [
        ("ledger_account_kind", "employee_ap"),
        ("journal_entry_type", "payroll"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_enum e \
             JOIN pg_type t ON t.oid = e.enumtypid \
             WHERE t.typnamespace = 'public'::regnamespace \
               AND t.typname = $1 \
               AND e.enumlabel = $2",
        )
        .bind(type_name)
        .bind(label)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing enum label {type_name}.{label}"
        );
    }

    expect_present(
        &pool,
        "SELECT count(*) FROM public.ledger_accounts \
         WHERE id = '00000000-0000-4000-8000-000000000006' \
           AND code = 'payroll_expenses' \
           AND kind = 'expense' \
           AND normal_side = 'debit'",
        "the seeded payroll_expenses control account",
        "payroll accrual postings have no debit control account",
    )
    .await;

    for table in [
        "payroll_profiles",
        "payroll_settlements",
        "payroll_settlement_items",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_class c \
             WHERE c.relnamespace = 'public'::regnamespace \
               AND c.relname = $1 \
               AND c.relkind = 'r'",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(count > 0, "baseline schema is missing table {table}");
    }

    for view in [
        "ledger_payroll_settlement_balances",
        "ledger_employee_balances",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_class c \
             WHERE c.relnamespace = 'public'::regnamespace \
               AND c.relname = $1 \
               AND c.relkind = 'v'",
        )
        .bind(view)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(count > 0, "baseline schema is missing view {view}");
    }

    for (table, column, target) in [
        (
            "journal_entries",
            "payroll_settlement_id",
            "payroll_settlements",
        ),
        ("payments", "payroll_profile_id", "payroll_profiles"),
        ("payments", "payroll_settlement_id", "payroll_settlements"),
        ("payroll_profiles", "user_id", "users"),
        ("payroll_profiles", "ledger_account_id", "ledger_accounts"),
        (
            "payroll_settlements",
            "payroll_profile_id",
            "payroll_profiles",
        ),
        ("payroll_settlements", "created_by", "users"),
        (
            "payroll_settlement_items",
            "payroll_settlement_id",
            "payroll_settlements",
        ),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class src ON src.oid = c.conrelid \
             JOIN pg_class tgt ON tgt.oid = c.confrelid \
             JOIN pg_attribute sc \
               ON sc.attrelid = c.conrelid AND sc.attnum = (c.conkey)[1] \
             JOIN pg_attribute tc \
               ON tc.attrelid = c.confrelid AND tc.attnum = (c.confkey)[1] \
             WHERE src.relnamespace = 'public'::regnamespace \
               AND tgt.relnamespace = 'public'::regnamespace \
               AND c.contype = 'f' \
               AND c.confdeltype = 'r' \
               AND array_length(c.conkey, 1) = 1 \
               AND array_length(c.confkey, 1) = 1 \
               AND src.relname = $1 \
               AND sc.attname = $2 \
               AND tgt.relname = $3 \
               AND tc.attname = 'id'",
        )
        .bind(table)
        .bind(column)
        .bind(target)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing ON DELETE RESTRICT FK {table}.{column} -> {target}.id"
        );
    }

    for (table, index, is_unique, is_partial) in [
        (
            "payroll_settlements",
            "payroll_settlements_idempotency_key_unique",
            true,
            true,
        ),
        (
            "payroll_settlements",
            "payroll_settlements_profile_date_id_idx",
            false,
            false,
        ),
        (
            "payroll_settlements",
            "payroll_settlements_date_id_idx",
            false,
            false,
        ),
        (
            "journal_entries",
            "journal_entries_one_per_payroll_settlement",
            true,
            true,
        ),
        ("payments", "payments_payroll_profile_id_idx", false, true),
        (
            "payments",
            "payments_payroll_settlement_id_idx",
            false,
            true,
        ),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_index i \
             JOIN pg_class tbl ON tbl.oid = i.indrelid \
             JOIN pg_class idx ON idx.oid = i.indexrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND idx.relname = $2 \
               AND i.indisvalid \
               AND i.indisunique = $3 \
               AND (i.indpred IS NOT NULL) = $4",
        )
        .bind(table)
        .bind(index)
        .bind(is_unique)
        .bind(is_partial)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing index {index} on {table}"
        );
    }

    for table in [
        "payroll_profiles",
        "payroll_settlements",
        "payroll_settlement_items",
    ] {
        for bit in [16_i16, 8_i16] {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) \
                 FROM pg_trigger t \
                 JOIN pg_class tbl ON tbl.oid = t.tgrelid \
                 WHERE tbl.relnamespace = 'public'::regnamespace \
                   AND tbl.relname = $1 \
                   AND NOT t.tgisinternal \
                   AND t.tgenabled <> 'D' \
                   AND (t.tgtype & $2) <> 0",
            )
            .bind(table)
            .bind(bit)
            .fetch_one(&pool)
            .await
            .expect("catalog introspection query must run");
            assert!(
                count > 0,
                "baseline schema is missing an enabled {table} trigger covering event bit {bit}"
            );
        }
    }

    for table in ["payroll_settlements", "payroll_settlement_items"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_trigger t \
             JOIN pg_class tbl ON tbl.oid = t.tgrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND NOT t.tgisinternal \
               AND t.tgenabled <> 'D' \
               AND t.tgconstraint <> 0 \
               AND t.tgdeferrable \
               AND t.tginitdeferred",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing deferred item-totals constraint trigger on {table}"
        );
    }
}

/// S1/S2/S5: debit notes, price-credit ledger integration, and the
/// owner-configurable price-update settings carry database-level guards.
#[sqlx::test]
async fn baseline_schema_enforces_debit_note_price_update_objects(pool: PgPool) {
    for (type_name, label) in [
        ("journal_entry_type", "debit_note"),
        ("journal_line_kind", "price_credit"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_enum e \
             JOIN pg_type t ON t.oid = e.enumtypid \
             WHERE t.typnamespace = 'public'::regnamespace \
               AND t.typname = $1 \
               AND e.enumlabel = $2",
        )
        .bind(type_name)
        .bind(label)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing enum label {type_name}.{label}"
        );
    }

    for (column, data_type) in [
        ("unpaid_sale_price_update_enabled", "boolean"),
        ("unpaid_sale_price_update_timing", "text"),
        ("unpaid_sale_price_update_direction", "text"),
        ("unpaid_sale_price_update_allow_waive", "boolean"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM information_schema.columns \
             WHERE table_schema = 'public' \
               AND table_name = 'app_settings' \
               AND column_name = $1 \
               AND data_type = $2 \
               AND is_nullable = 'NO'",
        )
        .bind(column)
        .bind(data_type)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing NOT NULL {data_type} app_settings.{column}"
        );
    }

    for constraint in [
        "app_settings_unpaid_sale_price_update_timing_check",
        "app_settings_unpaid_sale_price_update_direction_check",
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class tbl ON tbl.oid = c.conrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = 'app_settings' \
               AND c.contype = 'c' \
               AND c.conname = $1",
        )
        .bind(constraint)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing CHECK constraint {constraint} on app_settings"
        );
    }

    for (name, relkind) in [
        ("debit_notes", "r"),
        ("debit_note_items", "r"),
        ("debit_notes_doc_number_seq", "S"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_class c \
             WHERE c.relnamespace = 'public'::regnamespace \
               AND c.relname = $1 \
               AND c.relkind::text = $2",
        )
        .bind(name)
        .bind(relkind)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(count > 0, "baseline schema is missing object {name}");
    }

    for (table, column, target) in [
        ("debit_notes", "sale_id", "sales"),
        ("debit_notes", "customer_id", "customers"),
        ("debit_notes", "created_by", "users"),
        ("debit_note_items", "debit_note_id", "debit_notes"),
        ("debit_note_items", "sale_id", "sales"),
        ("debit_note_items", "sale_item_id", "sale_items"),
        ("debit_note_items", "product_id", "products"),
        ("journal_entries", "debit_note_id", "debit_notes"),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_constraint c \
             JOIN pg_class src ON src.oid = c.conrelid \
             JOIN pg_class tgt ON tgt.oid = c.confrelid \
             JOIN pg_attribute sc \
               ON sc.attrelid = c.conrelid AND sc.attnum = (c.conkey)[1] \
             JOIN pg_attribute tc \
               ON tc.attrelid = c.confrelid AND tc.attnum = (c.confkey)[1] \
             WHERE src.relnamespace = 'public'::regnamespace \
               AND tgt.relnamespace = 'public'::regnamespace \
               AND c.contype = 'f' \
               AND c.confdeltype = 'r' \
               AND array_length(c.conkey, 1) = 1 \
               AND array_length(c.confkey, 1) = 1 \
               AND src.relname = $1 \
               AND sc.attname = $2 \
               AND tgt.relname = $3 \
               AND tc.attname = 'id'",
        )
        .bind(table)
        .bind(column)
        .bind(target)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing ON DELETE RESTRICT FK {table}.{column} -> {target}.id"
        );
    }

    for (table, index, is_unique, is_partial) in [
        ("debit_notes", "debit_notes_sale_id_idx", false, false),
        ("debit_notes", "debit_notes_customer_id_idx", false, false),
        (
            "debit_note_items",
            "debit_note_items_debit_note_id_idx",
            false,
            false,
        ),
        (
            "debit_note_items",
            "debit_note_items_sale_item_id_idx",
            false,
            false,
        ),
        (
            "journal_entries",
            "journal_entries_one_per_debit_note",
            true,
            true,
        ),
    ] {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_index i \
             JOIN pg_class tbl ON tbl.oid = i.indrelid \
             JOIN pg_class idx ON idx.oid = i.indexrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND idx.relname = $2 \
               AND i.indisvalid \
               AND i.indisunique = $3 \
               AND (i.indpred IS NOT NULL) = $4",
        )
        .bind(table)
        .bind(index)
        .bind(is_unique)
        .bind(is_partial)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            count > 0,
            "baseline schema is missing index {index} on {table}"
        );
    }

    for table in ["debit_notes", "debit_note_items"] {
        for bit in [16_i16, 8_i16] {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) \
                 FROM pg_trigger t \
                 JOIN pg_class tbl ON tbl.oid = t.tgrelid \
                 WHERE tbl.relnamespace = 'public'::regnamespace \
                   AND tbl.relname = $1 \
                   AND NOT t.tgisinternal \
                   AND t.tgenabled <> 'D' \
                   AND (t.tgtype & $2) <> 0",
            )
            .bind(table)
            .bind(bit)
            .fetch_one(&pool)
            .await
            .expect("catalog introspection query must run");
            assert!(
                count > 0,
                "baseline schema is missing an enabled {table} trigger covering event bit {bit}"
            );
        }

        let deferred_constraint: i64 = sqlx::query_scalar(
            "SELECT count(*) \
             FROM pg_trigger t \
             JOIN pg_class tbl ON tbl.oid = t.tgrelid \
             WHERE tbl.relnamespace = 'public'::regnamespace \
               AND tbl.relname = $1 \
               AND NOT t.tgisinternal \
               AND t.tgenabled <> 'D' \
               AND t.tgconstraint <> 0 \
               AND t.tgdeferrable \
               AND t.tginitdeferred",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("catalog introspection query must run");
        assert!(
            deferred_constraint > 0,
            "baseline schema is missing a DEFERRABLE INITIALLY DEFERRED constraint trigger on {table}"
        );
    }
}

/// S2: `business_profile.document_footer` is a nullable text column bounded
/// at 300 characters by a named CHECK constraint, so the database remains the
/// backstop for oversize PDF footers even if an API path is bypassed.
#[sqlx::test]
async fn baseline_schema_enforces_business_profile_document_footer(pool: PgPool) {
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_attribute a \
         JOIN pg_class tbl ON tbl.oid = a.attrelid \
         JOIN pg_type t ON t.oid = a.atttypid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'business_profile' \
           AND tbl.relkind = 'r' \
           AND a.attname = 'document_footer' \
           AND NOT a.attisdropped \
           AND NOT a.attnotnull \
           AND t.typname = 'text' \
           AND t.typnamespace = 'pg_catalog'::regnamespace",
        "the nullable text column business_profile.document_footer",
        "generated PDF footers have nowhere to be stored",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_constraint c \
         JOIN pg_class tbl ON tbl.oid = c.conrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'business_profile' \
           AND c.contype = 'c' \
           AND c.conname = 'business_profile_document_footer_length_check'",
        "the business_profile document_footer length CHECK constraint",
        "an oversized footer can be stored and break the 300-character contract",
    )
    .await;

    let max = "x".repeat(300);
    let over = "x".repeat(301);
    sqlx::query("UPDATE business_profile SET document_footer = $1 WHERE id = true")
        .bind(&max)
        .execute(&pool)
        .await
        .expect("300-character footer must be accepted");
    let rejected = sqlx::query("UPDATE business_profile SET document_footer = $1 WHERE id = true")
        .bind(&over)
        .execute(&pool)
        .await;
    assert!(
        rejected.is_err(),
        "301-character footer must violate the CHECK constraint"
    );
}

/// S2: migration 0009 is additive over an already populated 0008 database:
/// existing profile data survives with a NULL `document_footer`, and the new
/// CHECK bound counts characters rather than UTF-8 bytes.
#[sqlx::test(migrations = false)]
async fn migration_0009_is_additive_over_populated_0008(pool: PgPool) {
    let migrations = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut conn = pool.acquire().await.expect("acquire connection");

    for file in [
        "0001_init.sql",
        "0002_unaccent_search.sql",
        "0003_purchase_orders.sql",
        "0004_purchase_order_conversion.sql",
        "0005_expenses_enum.sql",
        "0006_expenses.sql",
        "0007_payroll_enum.sql",
        "0008_payroll.sql",
    ] {
        let sql = std::fs::read_to_string(migrations.join(file))
            .unwrap_or_else(|err| panic!("read {file}: {err}"));
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await
            .unwrap_or_else(|err| panic!("apply {file}: {err}"));
    }

    // Seed a populated 0008 profile row before applying the additive migration.
    sqlx::query(
        "UPDATE business_profile
         SET trade_name = $1, bank_name = $2
         WHERE id = true",
    )
    .bind("Almacen Don Jose")
    .bind("Banco Ejemplo")
    .execute(&mut *conn)
    .await
    .expect("populate business_profile at 0008");

    let footer_migration =
        std::fs::read_to_string(migrations.join("0009_business_profile_document_footer.sql"))
            .expect("read 0009_business_profile_document_footer.sql");
    sqlx::raw_sql(sqlx::AssertSqlSafe(footer_migration))
        .execute(&mut *conn)
        .await
        .expect("apply 0009_business_profile_document_footer.sql");

    let (trade_name, bank_name, document_footer): (Option<String>, Option<String>, Option<String>) =
        sqlx::query_as(
            "SELECT trade_name, bank_name, document_footer
             FROM business_profile
             WHERE id = true",
        )
        .fetch_one(&mut *conn)
        .await
        .expect("read migrated business_profile");
    assert_eq!(trade_name.as_deref(), Some("Almacen Don Jose"));
    assert_eq!(bank_name.as_deref(), Some("Banco Ejemplo"));
    assert_eq!(document_footer, None);

    // `char_length` counts characters: 300 multibyte characters (600 bytes)
    // fit, while 301 characters are rejected by the named CHECK constraint.
    let max = "é".repeat(300);
    sqlx::query("UPDATE business_profile SET document_footer = $1 WHERE id = true")
        .bind(&max)
        .execute(&mut *conn)
        .await
        .expect("300 multibyte characters must be accepted");

    let over = "é".repeat(301);
    let rejected = sqlx::query("UPDATE business_profile SET document_footer = $1 WHERE id = true")
        .bind(&over)
        .execute(&mut *conn)
        .await
        .expect_err("301 multibyte characters must be rejected");
    match rejected {
        sqlx::Error::Database(db_err) => {
            assert_eq!(db_err.code().as_deref(), Some("23514"));
            assert_eq!(
                db_err.constraint(),
                Some("business_profile_document_footer_length_check")
            );
        }
        other => panic!("expected a CHECK violation, got {other:?}"),
    }
}
