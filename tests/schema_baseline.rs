//! Baseline-shape guard: the schema produced by the squashed four-file
//! baseline in `migrations/` must still carry the engine-level objects that
//! enforce identity and history. The squash claim used to live only in a
//! comment; this test applies `migrations/` to a fresh database per run and
//! asserts the objects exist, so a missing or incomplete baseline file fails
//! CI instead of shipping a schema without engine-level enforcement.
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

    // 6. The same two-event, enabled append-only trigger on `wallet_movements`;
    //    without it the money ledger can be rewritten after the fact.
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_trigger t \
         JOIN pg_class tbl ON tbl.oid = t.tgrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'wallet_movements' \
           AND NOT t.tgisinternal \
           AND t.tgenabled <> 'D' \
           AND (t.tgtype & 16) <> 0",
        "an enabled wallet_movements trigger that fires on UPDATE",
        "the wallet ledger can be rewritten, hiding money movements",
    )
    .await;
    expect_present(
        &pool,
        "SELECT count(*) \
         FROM pg_trigger t \
         JOIN pg_class tbl ON tbl.oid = t.tgrelid \
         WHERE tbl.relnamespace = 'public'::regnamespace \
           AND tbl.relname = 'wallet_movements' \
           AND NOT t.tgisinternal \
           AND t.tgenabled <> 'D' \
           AND (t.tgtype & 8) <> 0",
        "an enabled wallet_movements trigger that fires on DELETE",
        "wallet movements can be erased, hiding money movements",
    )
    .await;
}

#[sqlx::test]
async fn migration_0013_up_and_down_handle_collisions_sanitization_lockouts_and_null_emails(
    pool: sqlx::PgPool,
) {
    use organox::auth::validation::{ValidatedDisplayName, ValidatedUsername};
    use uuid::Uuid;

    const DOWN_SQL: &str = include_str!("../migrations/0013_user_identity_and_status.down.sql");
    const UP_SQL: &str = include_str!("../migrations/0013_user_identity_and_status.up.sql");

    // 1. Rollback must refuse to fabricate emails when any user has email IS NULL.
    let null_email_id = Uuid::now_v7();
    const DUMMY_PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0$aGFzaGhhc2hoYXNo";
    sqlx::query(
        "INSERT INTO public.users (id, username, display_name, email, password_hash, role, is_active)
         VALUES ($1, 'noemail', 'No Email', NULL, $2, 'owner', true)",
    )
    .bind(null_email_id)
    .bind(DUMMY_PHC)
    .execute(&pool)
    .await
    .unwrap();

    let mut failing_tx = pool.begin().await.unwrap();
    let rollback_err = sqlx::raw_sql(DOWN_SQL)
        .execute(&mut *failing_tx)
        .await
        .expect_err("down.sql must fail when any user has NULL email");
    assert!(
        rollback_err.to_string().contains("NULL email"),
        "unexpected rollback error: {rollback_err}"
    );
    failing_tx.rollback().await.unwrap();

    let synthetic_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.users WHERE email::text LIKE '%@local.invalid'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        synthetic_count, 0,
        "down.sql must never synthesize fake emails"
    );

    // 2. Give the user a real email, seed login_attempts (known + unknown username),
    //    and verify down.sql translates known lockouts to email and drops unknown ones.
    sqlx::query("UPDATE public.users SET email = 'alice@shop.test' WHERE id = $1")
        .bind(null_email_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.login_attempts (username, failed_count)
         VALUES ('noemail', 3), ('ghost_user', 2)",
    )
    .execute(&pool)
    .await
    .unwrap();

    sqlx::raw_sql(DOWN_SQL)
        .execute(&pool)
        .await
        .expect("down.sql must succeed when all users have real emails");

    let translated_attempts: Vec<String> =
        sqlx::query_scalar("SELECT email::text FROM public.login_attempts ORDER BY email")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        translated_attempts,
        vec!["alice@shop.test".to_string()],
        "down.sql must translate known user attempts to email and drop untranslatable usernames"
    );

    // 3. On the pre-0013 schema, seed tricky email local parts:
    //    - two rows sharing base 'abc'
    //    - a third row whose local part collides with the second row's disambiguated `abc-<id8>`
    //    - a row with >80 chars, control chars, and trailing punctuation near char 32
    let id1 = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
    let id2 = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
    let id3 = Uuid::parse_str("00000000-0000-0000-0000-000000000003").unwrap();
    let id4 = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let colliding_local = format!("abc-{}", &id2.to_string()[..8]);
    let long_ctrl_local = format!("{}\t\x07{}", "a".repeat(31), ".-".repeat(35));

    for (id, email) in [
        (id1, "abc@one.test".to_string()),
        (id2, "abc@two.test".to_string()),
        (id3, format!("{colliding_local}@three.test")),
        (id4, format!("{long_ctrl_local}@four.test")),
    ] {
        sqlx::query(
            "INSERT INTO public.users (id, email, password_hash, role)
             VALUES ($1, $2, $3, 'manager')",
        )
        .bind(id)
        .bind(email)
        .bind(DUMMY_PHC)
        .execute(&pool)
        .await
        .unwrap();
    }

    sqlx::raw_sql(UP_SQL)
        .execute(&pool)
        .await
        .expect("up.sql must backfill colliding and malformed local parts cleanly");

    let rows: Vec<(Uuid, String, String)> =
        sqlx::query_as("SELECT id, username::text, display_name FROM public.users ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 5);
    for (id, username, display_name) in &rows {
        ValidatedUsername::parse(username)
            .unwrap_or_else(|e| panic!("backfilled username for user {id} invalid: {e}"));
        ValidatedDisplayName::parse(display_name)
            .unwrap_or_else(|e| panic!("backfilled display_name for user {id} invalid: {e}"));
    }

    // Confirm login_attempts translated back to the backfilled username ('alice').
    let up_attempts: Vec<String> =
        sqlx::query_scalar("SELECT username::text FROM public.login_attempts")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(up_attempts, vec!["alice".to_string()]);
}
