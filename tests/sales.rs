//! Sales integration tests.
//!
//! What these tests protect, in order of importance:
//!  1. Completing a sale deducts stock exactly once.
//!  2. A sale with insufficient stock leaves NOTHING (no movements, completed
//!     sale, or modified cart).
//!  3. An abandoned draft never touches the stock ledger.
//!  4. The server calculates the total.

use crate::common;

use common::{app, seed_user_with_password, test_password};
use organox::auth::model::Role;
use organox::auth::repository::{self, NewUser};
use organox::auth::{password, validation};
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{self as catalog, CreateProductInput, RecordMovementInput};
use organox::customers::service::{self as customers, CreateCustomerInput, UpdateCustomerInput};
use organox::payments::model::WalletMovementKind;
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use organox::sales::model::{SalePaymentInput, SaleStatus};
use organox::sales::repository::CompletedSale;
use organox::sales::service::{self as sales, SalesError};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

/// Creates the cashier and returns both its ID and the generated password, so
/// an HTTP test can log in with the same value.
async fn seed_user(pool: &PgPool) -> Uuid {
    seed_user_with_password(pool, "cashier", Role::Owner)
        .await
        .0
}

async fn seed_product(pool: &PgPool, name: &str, price: Decimal) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: None,
            price: Some(price),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("product")
}

async fn seed_service(pool: &PgPool, name: &str, price: Decimal) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Service,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: None,
            price: Some(price),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("service")
}

async fn stock(pool: &PgPool, actor: Uuid, product: Uuid, qty: Decimal) {
    catalog::record_movement(
        pool,
        RecordMovementInput {
            product_id: product,
            reason: MovementReason::Purchase,
            quantity: qty,
            unit_cost: None,
            note: None,
            actor_id: actor,
        },
    )
    .await
    .expect("stock entry");
}

async fn current_stock(pool: &PgPool, product: Uuid) -> Decimal {
    catalog::get_product(pool, product)
        .await
        .expect("product")
        .stock
        .expect("stock")
}

/// A payment method is required to charge. Seeded once per test database so a
/// test that charges twice does not collide on the unique name.
async fn cash(pool: &PgPool) -> Uuid {
    let existing = sqlx::query_scalar("SELECT id FROM payment_methods WHERE name = 'Cash'")
        .fetch_optional(pool)
        .await
        .unwrap();
    if let Some(id) = existing {
        return id;
    }

    let wallet = payments::create_wallet(
        pool,
        CreateWalletInput {
            name: "Caja".to_string(),
        },
    )
    .await
    .expect("wallet");

    payments::create_method(
        pool,
        CreateMethodInput {
            name: "Cash".to_string(),
            wallet_id: wallet,
        },
    )
    .await
    .expect("method")
}

/// Charge the sale in full with cash. Every completion needs a payment, so this
/// keeps the tests about the rule they name instead of about plumbing.
async fn complete(
    pool: &PgPool,
    sale: Uuid,
    actor: Uuid,
    amount: Decimal,
) -> Result<CompletedSale, SalesError> {
    let method = cash(pool).await;
    sales::complete(
        pool,
        sale,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount,
            reference_number: None,
            note: None,
        }],
    )
    .await
}

// --- Draft --------------------------------------------------------------

/// Reloading the sales screen must not create new carts.
#[sqlx::test]
async fn open_draft_reuses_the_open_one(pool: PgPool) {
    let actor = seed_user(&pool).await;

    let (first, first_reused) = sales::open_draft(&pool, actor).await.unwrap();
    let (second, second_reused) = sales::open_draft(&pool, actor).await.unwrap();

    assert!(
        !first_reused,
        "first call must report a newly created draft"
    );
    assert!(second_reused, "second call must report a reused draft");
    assert_eq!(first, second, "must return the same open draft");

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sales WHERE status = 'draft'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

/// After completing a sale, the next `open_draft` creates a new draft.
#[sqlx::test]
async fn open_draft_creates_new_after_completion(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, first_reused) = sales::open_draft(&pool, actor).await.unwrap();
    assert!(!first_reused);
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    complete(&pool, draft, actor, dec!(100)).await.unwrap();

    let (next, next_reused) = sales::open_draft(&pool, actor).await.unwrap();
    assert!(
        !next_reused,
        "after completion, the next draft must not be marked reused"
    );
    assert_ne!(draft, next, "after completion, the next draft is new");
}

/// Concurrent `open_draft` calls by the same operator must collapse onto one
/// single open draft (exactly one `reused: false`, the rest `reused: true`).
#[sqlx::test]
async fn concurrent_open_draft_creates_only_one_draft_per_operator(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(8));

    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let pool = pool.clone();
        let barrier = std::sync::Arc::clone(&barrier);
        set.spawn(async move {
            barrier.wait().await;
            sales::open_draft(&pool, actor).await
        });
    }

    let mut results = Vec::new();
    while let Some(joined) = set.join_next().await {
        results.push(
            joined
                .expect("task must not panic")
                .expect("open_draft must succeed"),
        );
    }

    let first_id = results[0].0;
    assert!(
        results.iter().all(|(id, _)| *id == first_id),
        "all concurrent calls must return the same draft id: {results:?}"
    );
    let created_count = results.iter().filter(|(_, reused)| !reused).count();
    assert_eq!(
        created_count, 1,
        "exactly one concurrent caller must create the draft: {results:?}"
    );

    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sales WHERE created_by = $1 AND status = 'draft'")
            .bind(actor)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        count, 1,
        "database must hold at most one open draft per operator"
    );

    // Direct SQL insert of a second draft for the same operator is also rejected by the DB index.
    let dup_err =
        sqlx::query("INSERT INTO sales (id, status, created_by) VALUES ($1, 'draft', $2)")
            .bind(Uuid::now_v7())
            .bind(actor)
            .execute(&pool)
            .await
            .expect_err("partial unique index must reject a second open draft for the same user");
    let db_err = dup_err.as_database_error().expect("database error");
    assert_eq!(db_err.code().as_deref(), Some("23505"));
    assert_eq!(
        db_err.constraint(),
        Some("sales_one_open_draft_per_user_idx")
    );
}

// --- Items --------------------------------------------------------------

#[sqlx::test]
async fn adding_the_same_product_sums_quantity_and_freezes_price(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(2))
        .await
        .unwrap();
    let sale = sales::add_item(&pool, draft, product, dec!(3))
        .await
        .unwrap();

    assert_eq!(sale.item_count(), 1, "the same product is a single row");
    assert_eq!(sale.items[0].quantity, dec!(5));
    // The price comes from the product and is frozen in the item.
    assert_eq!(sale.items[0].unit_price, dec!(1500.50));
    assert_eq!(sale.total(), dec!(7502.50));
}

/// Changing the product price does NOT change the open cart total: the item
/// froze the price when it was added.
#[sqlx::test]
async fn price_change_does_not_alter_an_open_draft(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(2))
        .await
        .unwrap();

    catalog::update_product(
        &pool,
        product,
        catalog::UpdateProductInput {
            sku: None,
            barcode: None,
            name: None,
            description: None,
            cost: None,
            price: Some(dec!(999)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
            is_active: None,
        },
    )
    .await
    .unwrap();

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.total(), dec!(200), "the price was frozen when added");
}

#[sqlx::test]
async fn service_cannot_be_sold_as_item(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let service = seed_service(&pool, "Delivery", dec!(8000)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    let err = sales::add_item(&pool, draft, service, dec!(1))
        .await
        .expect_err("a service has no stock and cannot be sold as an item");

    assert!(matches!(err, SalesError::ServiceNotSellable));

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sale_items")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn quantity_must_be_positive(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    let err = sales::add_item(&pool, draft, product, dec!(0))
        .await
        .expect_err("quantity 0");
    assert!(matches!(err, SalesError::QuantityNotPositive));
}

#[sqlx::test]
async fn set_quantity_zero_removes_the_item(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(2))
        .await
        .unwrap();

    let sale = sales::set_item_quantity(&pool, draft, product, dec!(0))
        .await
        .unwrap();
    assert_eq!(sale.item_count(), 0);
    assert_eq!(sale.total(), Decimal::ZERO);
}

// --- Completion ---------------------------------------------------------

#[sqlx::test]
async fn completing_a_sale_discounts_stock_exactly_once(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(3))
        .await
        .unwrap();
    let done = complete(&pool, draft, actor, dec!(4501.50)).await.unwrap();

    assert_eq!(done.total, dec!(4501.50));
    assert_eq!(done.movement_ids.len(), 1);
    assert_eq!(current_stock(&pool, product).await, dec!(7));

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Completed);
    assert!(sale.completed_at.is_some());

    // Only one outgoing movement: completing the same draft twice is impossible
    // because it is no longer editable.
    let sale_movements: i64 =
        sqlx::query_scalar("SELECT count(*) FROM stock_movements WHERE reason = 'sale'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(sale_movements, 1);

    let source: (Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT sale_id, purchase_id, credit_note_id, purchase_return_id \
         FROM stock_movements WHERE reason = 'sale'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(source, (Some(draft), None, None, None));
}

/// `stock_movements.unit_cost` on a sale is the product's cost snapshot, not
/// the retail unit price frozen on the sale line.
#[sqlx::test]
async fn completing_a_sale_records_product_cost_as_unit_cost(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    sqlx::query("UPDATE products SET cost = $2 WHERE id = $1")
        .bind(product)
        .bind(dec!(900.25))
        .execute(&pool)
        .await
        .unwrap();
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(3))
        .await
        .unwrap();
    complete(&pool, draft, actor, dec!(4501.50)).await.unwrap();

    let unit_cost: Option<Decimal> = sqlx::query_scalar(
        "SELECT unit_cost FROM stock_movements \
         WHERE sale_id = $1 AND product_id = $2 AND reason = 'sale'",
    )
    .bind(draft)
    .bind(product)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unit_cost, Some(dec!(900.25)));
    assert_ne!(unit_cost, Some(dec!(1500.50)));
}

/// A product deactivated after it joined a draft cannot be sold on completion:
/// 409 conflict, readable detail, and neither the sale nor the stock ledger move.
#[sqlx::test]
async fn http_completing_a_sale_with_a_deactivated_product_is_rejected(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    catalog::deactivate_product(&pool, product)
        .await
        .expect("deactivate product");

    let cookie = login_cookie(&pool, &password).await;
    let method = cash(&pool).await;
    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }]
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    assert_eq!(
        problem_detail(response).await,
        "the product Flour is deactivated and cannot be sold"
    );

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
}

#[sqlx::test]
async fn completing_twice_is_rejected(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    complete(&pool, draft, actor, dec!(100)).await.unwrap();

    let err = sales::complete(&pool, draft, actor, &[])
        .await
        .expect_err("already completed");
    assert!(matches!(err, SalesError::NotEditable));

    // Stock was deducted only once.
    assert_eq!(current_stock(&pool, product).await, dec!(9));
}

/// The most important test: without stock, completion fails and **leaves nothing**.
#[sqlx::test]
async fn insufficient_stock_leaves_no_state_change(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(2)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(5))
        .await
        .unwrap();

    let err = complete(&pool, draft, actor, dec!(500))
        .await
        .expect_err("insufficient stock");

    match err {
        SalesError::InsufficientStock {
            product_name,
            available,
            requested,
        } => {
            assert_eq!(product_name, "Flour");
            assert_eq!(available, dec!(2));
            assert_eq!(requested, dec!(5));
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // Nothing changed: status, stock, and sale movements are unchanged.
    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft, "still a draft");
    assert_eq!(current_stock(&pool, product).await, dec!(2));

    let sale_movements: i64 =
        sqlx::query_scalar("SELECT count(*) FROM stock_movements WHERE reason = 'sale'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(sale_movements, 0);
}

/// With the store setting enabled, completion succeeds without stock and the
/// ledger records the sale, leaving the balance negative.
#[sqlx::test]
async fn sale_without_stock_completes_when_the_store_allows_it(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(2)).await;

    sqlx::query("UPDATE app_settings SET allow_out_of_stock_sales = true WHERE id = true")
        .execute(&pool)
        .await
        .expect("enable selling without stock");

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(5))
        .await
        .unwrap();

    complete(&pool, draft, actor, dec!(500))
        .await
        .expect("a sale without stock completes when the store allows it");

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Completed);
    assert_eq!(current_stock(&pool, product).await, dec!(-3));
}

/// Register A sees the draft, not deducted stock. Stock falls only upon
/// completion, at which point B's draft becomes invalid.
#[sqlx::test]
async fn two_drafts_competing_for_the_last_units(pool: PgPool) {
    let actor_a = seed_user(&pool).await;
    let actor_b = {
        let password_b = test_password();
        let username = validation::ValidatedUsername::parse("register2").unwrap();
        let display_name = validation::ValidatedDisplayName::parse("Register 2").unwrap();
        let hash = password::hash(&password_b).unwrap();
        repository::create_user(
            &pool,
            NewUser {
                username: &username,
                display_name: &display_name,
                email: None,
                password_hash: &hash,
                role: Role::Manager,
            },
        )
        .await
        .unwrap()
    };

    let product = seed_product(&pool, "Last unit", dec!(500)).await;
    stock(&pool, actor_a, product, dec!(1)).await;

    let (draft_a, _) = sales::open_draft(&pool, actor_a).await.unwrap();
    let (draft_b, _) = sales::open_draft(&pool, actor_b).await.unwrap();
    sales::add_item(&pool, draft_a, product, dec!(1))
        .await
        .unwrap();
    sales::add_item(&pool, draft_b, product, dec!(1))
        .await
        .unwrap();

    // A completes the sale: it wins.
    complete(&pool, draft_a, actor_a, dec!(500)).await.unwrap();
    assert_eq!(current_stock(&pool, product).await, dec!(0));

    // B cannot complete the sale: the unit is already gone.
    let err = complete(&pool, draft_b, actor_b, dec!(500))
        .await
        .expect_err("no stock remains");
    assert!(matches!(err, SalesError::InsufficientStock { .. }));
}

#[sqlx::test]
async fn empty_sale_cannot_be_completed(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();

    let err = sales::complete(&pool, draft, actor, &[])
        .await
        .expect_err("empty cart");
    assert!(matches!(err, SalesError::EmptySale));
}

/// An abandoned draft never touches the stock ledger: stock is not deducted
/// until completion.
#[sqlx::test]
async fn abandoned_draft_never_touches_stock_ledger(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(4))
        .await
        .unwrap();
    sales::cancel(&pool, draft).await.unwrap();

    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert!(matches!(
        sales::get(&pool, draft).await,
        Err(SalesError::NotFound)
    ));
    let draft_items: i64 = sqlx::query_scalar("SELECT count(*) FROM sale_items WHERE sale_id = $1")
        .bind(draft)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(draft_items, 0);

    let sale_movements: i64 =
        sqlx::query_scalar("SELECT count(*) FROM stock_movements WHERE reason = 'sale'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(sale_movements, 0);
}

#[sqlx::test]
async fn cancelling_a_completed_sale_is_rejected(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    complete(&pool, draft, actor, dec!(100)).await.unwrap();

    let err = sales::cancel(&pool, draft)
        .await
        .expect_err("already completed");
    assert!(matches!(err, SalesError::NotEditable));
}

#[sqlx::test]
async fn completed_sales_are_listed_newest_first_and_paginated(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let mut ids = Vec::new();
    for _ in 0..3 {
        let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
        sales::add_item(&pool, draft, product, dec!(1))
            .await
            .unwrap();
        complete(&pool, draft, actor, dec!(100)).await.unwrap();
        ids.push(draft);
    }

    let (all, total) = sales::list_completed(&pool, 10, 0).await.unwrap();
    assert_eq!(total, 3);
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|s| s.status == SaleStatus::Completed));
    assert_eq!(all[0].id, ids[2], "newest sale first");
    assert_eq!(all[2].id, ids[0], "oldest sale last");

    // Consecutive pages never overlap, follow the same order, and both report
    // the size of the whole result, not of their own window.
    let (first, first_total) = sales::list_completed(&pool, 2, 0).await.unwrap();
    let (second, second_total) = sales::list_completed(&pool, 2, 2).await.unwrap();
    assert_eq!(first_total, 3);
    assert_eq!(second_total, 3);
    let paged: Vec<Uuid> = first.iter().chain(second.iter()).map(|s| s.id).collect();
    assert_eq!(paged, vec![ids[2], ids[1], ids[0]]);

    // A page past the end still reports the real total instead of zero.
    let (beyond, beyond_total) = sales::list_completed(&pool, 2, 10).await.unwrap();
    assert!(beyond.is_empty());
    assert_eq!(beyond_total, 3);
}

#[sqlx::test]
async fn http_sales_list_paginates(pool: PgPool) {
    use tower::ServiceExt;

    let (_, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    let actor: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = 'cashier'")
        .fetch_one(&pool)
        .await
        .unwrap();
    stock(&pool, actor, product, dec!(10)).await;

    let mut ids = Vec::new();
    for _ in 0..2 {
        let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
        sales::add_item(&pool, draft, product, dec!(1))
            .await
            .unwrap();
        complete(&pool, draft, actor, dec!(100)).await.unwrap();
        ids.push(draft.to_string());
    }

    let cookie = login_cookie(&pool, &password).await;

    let first: serde_json::Value = {
        let res = app(pool.clone())
            .oneshot(
                with_session("GET", "/api/v1/sales?limit=1&offset=0", &cookie)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 65536).await.unwrap())
            .unwrap()
    };
    assert_eq!(first["limit"], 1);
    assert_eq!(first["offset"], 0);
    assert_eq!(first["total"], 2);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][0]["id"], ids[1].as_str());

    let second: Vec<String> = {
        let res = app(pool.clone())
            .oneshot(
                with_session("GET", "/api/v1/sales?limit=1&offset=1", &cookie)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 65536).await.unwrap())
                .unwrap();
        assert_eq!(body["total"], 2);
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(second, vec![ids[0].clone()]);

    // Defaults keep the first page; out-of-range values are clamped.
    let defaults: serde_json::Value = {
        let res = app(pool.clone())
            .oneshot(
                with_session("GET", "/api/v1/sales", &cookie)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 65536).await.unwrap())
            .unwrap()
    };
    assert_eq!(defaults["limit"], 50);
    assert_eq!(defaults["offset"], 0);
    assert_eq!(defaults["total"], 2);

    let clamped: serde_json::Value = {
        let res = app(pool.clone())
            .oneshot(
                with_session("GET", "/api/v1/sales?limit=0&offset=-5", &cookie)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 65536).await.unwrap())
            .unwrap()
    };
    assert_eq!(clamped["limit"], 1);
    assert_eq!(clamped["offset"], 0);
}

async fn get_json(pool: &PgPool, cookie: &str, uri: &str) -> serde_json::Value {
    use tower::ServiceExt;
    let res = app(pool.clone())
        .oneshot(
            with_session("GET", uri, cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), axum::http::StatusCode::OK);
    serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 65536).await.unwrap()).unwrap()
}

/// Every sale read reports how it was paid: each checkout tender with its
/// method, wallet and amount, plus the on-account part.
#[sqlx::test]
async fn sale_reads_report_each_payment_and_the_on_account_part(pool: PgPool) {
    let (actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;

    // A draft has no payments and nothing on account.
    let draft_body = get_json(&pool, &cookie, &format!("/api/v1/sales/{draft}")).await;
    assert_eq!(draft_body["payments"], serde_json::json!([]));
    assert_eq!(draft_body["on_account"], "0.00");

    let cash_method = cash(&pool).await;
    let cash_wallet = wallet_for(&pool, cash_method).await;
    let card_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Banco".to_string(),
        },
    )
    .await
    .unwrap();
    let card_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: card_wallet,
        },
    )
    .await
    .unwrap();

    // Two tenders on one sale: both come back in posting order.
    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [
                { "payment_method_id": cash_method, "amount": "60.00" },
                { "payment_method_id": card_method, "amount": "40.00" }
            ]
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let expected_split = serde_json::json!([
        {
            "payment_method_id": cash_method,
            "payment_method_name": "Cash",
            "wallet_id": cash_wallet,
            "wallet_name": "Caja",
            "amount": "60.00",
            "reference_number": null,
            "note": null
        },
        {
            "payment_method_id": card_method,
            "payment_method_name": "Card",
            "wallet_id": card_wallet,
            "wallet_name": "Banco",
            "amount": "40.00",
            "reference_number": null,
            "note": null
        }
    ]);
    let detail = get_json(&pool, &cookie, &format!("/api/v1/sales/{draft}")).await;
    assert_eq!(detail["total"], "100.00");
    assert_eq!(detail["on_account"], "0.00");
    assert_eq!(detail["payments"], expected_split);

    // The list carries the same payments for its rows.
    let list = get_json(&pool, &cookie, "/api/v1/sales?limit=10").await;
    assert_eq!(list["items"][0]["id"], serde_json::json!(draft));
    assert_eq!(list["items"][0]["payments"], expected_split);
    assert_eq!(list["items"][0]["on_account"], "0.00");

    // A registered sale paid partly on account: the tender is the cash part
    // and the rest is reported on account, so payments plus on account equals
    // the total.
    let (second, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, second, product, dec!(1))
        .await
        .unwrap();
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, second, Some(customer))
        .await
        .unwrap();
    let response = http_complete(
        &pool,
        &cookie,
        second,
        serde_json::json!({
            "payments": [ { "payment_method_id": cash_method, "amount": "40.00" } ],
            "on_account": "60.00"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let detail = get_json(&pool, &cookie, &format!("/api/v1/sales/{second}")).await;
    assert_eq!(detail["total"], "100.00");
    assert_eq!(detail["on_account"], "60.00");
    assert_eq!(
        detail["payments"],
        serde_json::json!([
            {
                "payment_method_id": cash_method,
                "payment_method_name": "Cash",
                "wallet_id": cash_wallet,
                "wallet_name": "Caja",
                "amount": "40.00",
                "reference_number": null,
                "note": null
            }
        ])
    );

    let list = get_json(&pool, &cookie, "/api/v1/sales?limit=10").await;
    assert_eq!(list["items"][0]["id"], serde_json::json!(second));
    assert_eq!(list["items"][0]["on_account"], "60.00");
    assert_eq!(list["items"][0]["payments"], detail["payments"]);
}

// --- Customer -----------------------------------------------------------

async fn seed_customer(pool: &PgPool, name: &str) -> Uuid {
    seed_customer_with_limit(pool, name, None).await
}

/// A customer whose credit limit is already on the registry: the state the
/// limit tests start from, written the way the route that owns the field
/// writes it.
async fn seed_customer_with_limit(pool: &PgPool, name: &str, limit: Option<Decimal>) -> Uuid {
    customers::create_customer(
        pool,
        CreateCustomerInput {
            name: name.to_string(),
            tax_id: None,
            email: None,
            phone: None,
            credit_limit: limit,

            payment_term_days: None,
        },
    )
    .await
    .expect("customer")
}

async fn rename_customer(pool: &PgPool, id: Uuid, name: &str) {
    customers::update_customer(
        pool,
        id,
        UpdateCustomerInput {
            name: Some(name.to_string()),
            tax_id: None,
            email: None,
            phone: None,
            is_active: None,
            credit_limit: None,

            payment_term_days: None,
        },
    )
    .await
    .expect("rename");
}

async fn stored_customer_id(pool: &PgPool, sale: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT customer_id FROM sales WHERE id = $1")
        .bind(sale)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored_customer_name(pool: &PgPool, sale: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT customer_name FROM sales WHERE id = $1")
        .bind(sale)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Attaching writes the column; clearing returns it to NULL. Both only on a
/// draft.
#[sqlx::test]
async fn a_draft_accepts_and_then_clears_a_customer(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();

    assert_eq!(stored_customer_id(&pool, draft).await, Some(customer));
    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.customer_id, Some(customer));
    assert_eq!(sale.customer_name.as_deref(), Some("Ana Pérez"));

    sales::set_customer(&pool, draft, None).await.unwrap();

    assert_eq!(stored_customer_id(&pool, draft).await, None);
    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.customer_id, None);
    assert_eq!(sale.customer_name, None);
}

/// A completed sale is a fact and refuses customer changes (`NotEditable`);
/// a discarded draft is physically deleted and returns `NotFound`.
#[sqlx::test]
async fn a_closed_sale_refuses_a_customer_change(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    complete(&pool, draft, actor, dec!(100)).await.unwrap();

    let err = sales::set_customer(&pool, draft, Some(customer))
        .await
        .expect_err("a completed sale cannot take a customer");
    assert!(matches!(err, SalesError::NotEditable));
    assert_eq!(stored_customer_id(&pool, draft).await, None);

    let (discarded, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::cancel(&pool, discarded).await.unwrap();
    let err = sales::set_customer(&pool, discarded, Some(customer))
        .await
        .expect_err("a discarded draft no longer exists");
    assert!(matches!(err, SalesError::NotFound));
}

/// Unknown id: the draft is left untouched.
#[sqlx::test]
async fn an_unknown_customer_cannot_be_attached(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();

    let err = sales::set_customer(&pool, draft, Some(Uuid::now_v7()))
        .await
        .expect_err("no such customer");
    assert!(matches!(err, SalesError::NotFound));
    assert_eq!(stored_customer_id(&pool, draft).await, None);
}

/// A deactivated customer cannot be attached to a draft (enforced inside the
/// draft update transaction with `FOR SHARE`).
#[sqlx::test]
async fn a_deactivated_customer_cannot_be_attached(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    customers::deactivate_customer(&pool, customer)
        .await
        .unwrap();

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    let err = sales::set_customer(&pool, draft, Some(customer))
        .await
        .expect_err("a deactivated customer cannot be attached");
    assert!(matches!(err, SalesError::CustomerInactive));
    assert_eq!(stored_customer_id(&pool, draft).await, None);
}

/// Concurrent customer deactivation must serialize against `set_customer` so a
/// deactivated customer can never be attached to a draft via TOCTOU.
#[sqlx::test]
async fn set_customer_serializes_with_concurrent_deactivation(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();

    // Hold a row lock deactivating the customer without committing yet.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE customers SET is_active = false WHERE id = $1")
        .bind(customer)
        .execute(&mut *tx)
        .await
        .unwrap();

    let pool_clone = pool.clone();
    let handle =
        tokio::spawn(async move { sales::set_customer(&pool_clone, draft, Some(customer)).await });

    // Give `set_customer` time to reach the customer row lock.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    tx.commit().await.unwrap();

    let err = handle
        .await
        .expect("task must not panic")
        .expect_err("must reject customer deactivated concurrently");
    assert!(
        matches!(err, SalesError::CustomerInactive),
        "expected CustomerInactive, got {err:?}"
    );
    assert_eq!(stored_customer_id(&pool, draft).await, None);
}

/// While the sale is a draft the name follows the registry (the sale is still
/// editable, so the name is too); after completion the frozen snapshot wins,
/// so a rename never rewrites what the charged sale says.
#[sqlx::test]
async fn the_customer_name_freezes_at_completion(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();

    // Draft: the name comes from the joined customer and tracks a rename.
    rename_customer(&pool, customer, "Ana Gómez").await;
    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.customer_name.as_deref(), Some("Ana Gómez"));
    assert_eq!(
        stored_customer_name(&pool, draft).await,
        None,
        "a draft stores no snapshot yet"
    );

    complete(&pool, draft, actor, dec!(100)).await.unwrap();
    assert_eq!(
        stored_customer_name(&pool, draft).await.as_deref(),
        Some("Ana Gómez")
    );

    rename_customer(&pool, customer, "Ana Smith").await;
    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(
        sale.customer_name.as_deref(),
        Some("Ana Gómez"),
        "the snapshot wins after completion"
    );
}

/// A customer deactivated between the attach and the checkout does NOT block
/// the sale: the goods already left, and the snapshot is still taken.
#[sqlx::test]
async fn a_customer_deactivated_mid_draft_does_not_block_checkout(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    customers::deactivate_customer(&pool, customer)
        .await
        .unwrap();

    complete(&pool, draft, actor, dec!(100)).await.unwrap();
    assert_eq!(
        stored_customer_name(&pool, draft).await.as_deref(),
        Some("Ana Pérez")
    );
}

// --- Payment ------------------------------------------------------------

async fn wallet_for(pool: &PgPool, method: Uuid) -> Uuid {
    payments::list_methods(pool, true)
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.id == method)
        .expect("method")
        .wallet_id
}

async fn wallet_balance(pool: &PgPool, wallet: Uuid) -> Decimal {
    payments::get_wallet(pool, wallet).await.unwrap().balance
}

async fn payment_movement_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM journal_lines WHERE line_kind = 'cash_leg'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Charging a sale must move the money, not only the stock: the same operation,
/// the same transaction.
#[sqlx::test]
async fn charging_a_sale_credits_the_method_wallet(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(2))
        .await
        .unwrap();

    let method = cash(&pool).await;
    let wallet = wallet_for(&pool, method).await;

    let done = sales::complete(
        &pool,
        draft,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: dec!(3001.00),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .unwrap();

    assert_eq!(done.payment_movement_ids.len(), 1);
    assert_eq!(wallet_balance(&pool, wallet).await, dec!(3001.00));

    let movements = payments::list_movements(&pool, wallet, 10, None)
        .await
        .unwrap();
    assert_eq!(movements.len(), 1);
    assert_eq!(movements[0].kind, WalletMovementKind::SalePayment);
    assert_eq!(movements[0].sale_id, Some(draft));
    assert_eq!(movements[0].payment_method_id, Some(method));
    assert_eq!(movements[0].amount, dec!(3001.00));
}

/// Half cash, half card: one sale, two wallets, two ledger lines.
#[sqlx::test]
async fn a_split_payment_credits_every_wallet(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    let cash_method = cash(&pool).await;
    let cash_wallet = wallet_for(&pool, cash_method).await;
    let card_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Banco".to_string(),
        },
    )
    .await
    .unwrap();
    let card_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Card".to_string(),
            wallet_id: card_wallet,
        },
    )
    .await
    .unwrap();

    sales::complete(
        &pool,
        draft,
        actor,
        &[
            SalePaymentInput {
                payment_method_id: cash_method,
                amount: dec!(60),
                reference_number: None,
                note: None,
            },
            SalePaymentInput {
                payment_method_id: card_method,
                amount: dec!(40),
                reference_number: None,
                note: None,
            },
        ],
    )
    .await
    .unwrap();

    assert_eq!(wallet_balance(&pool, cash_wallet).await, dec!(60));
    assert_eq!(wallet_balance(&pool, card_wallet).await, dec!(40));
    assert_eq!(payment_movement_count(&pool).await, 2);
}

/// A payment that does not match the total is not "almost right": the sale stays
/// a draft and nothing enters either ledger.
#[sqlx::test]
async fn a_payment_that_does_not_add_up_leaves_no_trace(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(2))
        .await
        .unwrap();

    let method = cash(&pool).await;
    let wallet = wallet_for(&pool, method).await;

    let err = sales::complete(
        &pool,
        draft,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: dec!(150),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect_err("150 is not the 200 total");

    match err {
        SalesError::PaymentMismatch {
            total,
            paid,
            on_account,
        } => {
            assert_eq!(total, dec!(200));
            assert_eq!(paid, dec!(150));
            assert_eq!(on_account, Decimal::ZERO);
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(wallet_balance(&pool, wallet).await, Decimal::ZERO);

    let sale_movements: i64 =
        sqlx::query_scalar("SELECT count(*) FROM stock_movements WHERE reason = 'sale'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(sale_movements, 0);
}

/// An empty payment list cannot cover a positive total on its own: nothing is
/// collected and nothing is owed, so there is nothing to complete the sale
/// with. (The account can cover it — that is the on-account section's rule.)
#[sqlx::test]
async fn an_empty_payment_list_cannot_cover_a_positive_total_on_its_own(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    let err = sales::complete(&pool, draft, actor, &[])
        .await
        .expect_err("a sale cannot close without saying how it was paid");
    assert!(matches!(
        err,
        SalesError::PaymentMismatch { total, paid, on_account }
            if total == dec!(100) && paid == Decimal::ZERO && on_account == Decimal::ZERO
    ));
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(payment_movement_count(&pool).await, 0);
}

/// A zero-total sale (a sample, a warranty replacement) has no money to route,
/// so it needs no payment. Before this feature it completed with no payments at
/// all, and making it impossible would be a regression dressed as a rule.
#[sqlx::test]
async fn a_zero_total_sale_needs_no_payment(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Sample", dec!(0)).await;
    stock(&pool, actor, product, dec!(5)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    let done = sales::complete(&pool, draft, actor, &[])
        .await
        .expect("a 0.00 total has nothing to collect");

    assert_eq!(done.total, Decimal::ZERO);
    assert!(done.payment_movement_ids.is_empty());
    assert_eq!(current_stock(&pool, product).await, dec!(4));
    assert_eq!(payment_movement_count(&pool).await, 0);
}

/// The wallet on a movement is the one that received the money, not the one the
/// method points at today. Without this test, re-pointing a method could move
/// yesterday's money and nobody would notice.
#[sqlx::test]
async fn repointing_a_method_does_not_move_a_recorded_payment(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    let method = cash(&pool).await;
    let cash_wallet = wallet_for(&pool, method).await;
    let bank = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Banco".to_string(),
        },
    )
    .await
    .unwrap();

    sales::complete(
        &pool,
        draft,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: dec!(100),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .unwrap();

    payments::update_method(
        &pool,
        method,
        organox::payments::service::UpdateMethodInput {
            name: None,
            wallet_id: Some(bank),
            is_active: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(
        wallet_balance(&pool, cash_wallet).await,
        dec!(100),
        "the money stays in the wallet that received it"
    );
    assert_eq!(wallet_balance(&pool, bank).await, Decimal::ZERO);
}

/// Three decimals are rejected instead of silently rounded: charging 100.005 as
/// 100.00 changes what the client asked for.
#[sqlx::test]
async fn a_payment_with_three_decimals_is_rejected(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    let method = cash(&pool).await;
    let err = sales::complete(
        &pool,
        draft,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: dec!(100.005),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect_err("three decimals cannot be charged");

    assert!(matches!(err, SalesError::PaymentAmountPrecision));
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(payment_movement_count(&pool).await, 0);
}

#[sqlx::test]
async fn a_deactivated_method_cannot_charge(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    let method = cash(&pool).await;
    payments::update_method(
        &pool,
        method,
        organox::payments::service::UpdateMethodInput {
            name: None,
            wallet_id: None,
            is_active: Some(false),
        },
    )
    .await
    .unwrap();

    let err = sales::complete(
        &pool,
        draft,
        actor,
        &[SalePaymentInput {
            payment_method_id: method,
            amount: dec!(100),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect_err("the method is inactive");
    assert!(matches!(err, SalesError::PaymentMethodUnavailable));
    assert_eq!(current_stock(&pool, product).await, dec!(10));
}

#[sqlx::test]
async fn an_unknown_method_cannot_charge(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    let err = sales::complete(
        &pool,
        draft,
        actor,
        &[SalePaymentInput {
            payment_method_id: Uuid::now_v7(),
            amount: dec!(100),
            reference_number: None,
            note: None,
        }],
    )
    .await
    .expect_err("unknown method");
    assert!(matches!(err, SalesError::PaymentMethodUnavailable));
}

// --- HTTP ---------------------------------------------------------------

fn with_session(method: &str, uri: &str, cookie: &str) -> axum::http::request::Builder {
    axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", format!("session={cookie}"))
}

async fn login_cookie(pool: &PgPool, password: &str) -> String {
    use tower::ServiceExt;
    let response = app(pool.clone())
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "username": "cashier", "password": password }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_string()
}

#[sqlx::test]
async fn http_sale_flow_returns_server_computed_total(pool: PgPool) {
    use tower::ServiceExt;

    let (_, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(1500.50)).await;
    // `query` without a macro needs no `.sqlx/` cache; this test only needs
    // an ID, not query type checking.
    let actor: uuid::Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = 'cashier'")
        .fetch_one(&pool)
        .await
        .unwrap();
    stock(&pool, actor, product, dec!(10)).await;

    let cookie = login_cookie(&pool, &password).await;

    let draft = app(pool.clone())
        .oneshot(
            with_session("POST", "/api/v1/sales/draft", &cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        draft.status() == axum::http::StatusCode::CREATED
            || draft.status() == axum::http::StatusCode::OK
    );
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(draft.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    let sale_id = body["id"].as_str().unwrap().to_string();

    let added = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{sale_id}/items"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "product_id": product, "quantity": "2" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(added.status(), axum::http::StatusCode::OK);

    let sale: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(added.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();

    // Decimals as strings, with the total calculated by the server.
    assert_eq!(sale["total"], "3001.00");
    assert_eq!(
        sale["operator"],
        serde_json::json!({ "id": actor.to_string(), "display_name": "cashier" })
    );
    assert_eq!(sale["operator"].as_object().unwrap().len(), 2);
    assert_eq!(sale["item_count"], 1);
    assert_eq!(sale["items"][0]["subtotal"], "3001.00");
}

#[sqlx::test]
async fn http_open_draft_reports_created_then_reused(pool: PgPool) {
    use tower::ServiceExt;

    let (_, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;

    let first = app(pool.clone())
        .oneshot(
            with_session("POST", "/api/v1/sales/draft", &cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), axum::http::StatusCode::CREATED);
    let first_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(first.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(first_body["reused"], false);
    let first_id = first_body["id"].as_str().expect("draft id");

    let second = app(pool.clone())
        .oneshot(
            with_session("POST", "/api/v1/sales/draft", &cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second.status(), axum::http::StatusCode::OK);
    let second_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(second.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(second_body["reused"], true);
    assert_eq!(second_body["id"].as_str().expect("draft id"), first_id);
}

/// The route and the response shape: 204 on attach and on clear, the two
/// fields present in the sale JSON, and `null` for both on a sale without a
/// customer.
#[sqlx::test]
async fn http_customer_route_attaches_clears_and_reports_the_fields(pool: PgPool) {
    use tower::ServiceExt;

    let (_, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    let cookie = login_cookie(&pool, &password).await;

    let draft = app(pool.clone())
        .oneshot(
            with_session("POST", "/api/v1/sales/draft", &cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(draft.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    let sale_id = body["id"].as_str().unwrap().to_string();

    // A sale without a customer reports null for both fields.
    let sale: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(
            app(pool.clone())
                .oneshot(
                    with_session("GET", &format!("/api/v1/sales/{sale_id}"), &cookie)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .into_body(),
            65536,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(sale["customer_id"], serde_json::Value::Null);
    assert_eq!(sale["customer_name"], serde_json::Value::Null);

    let put = app(pool.clone())
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{sale_id}/customer"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "customer_id": customer }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put.status(), axum::http::StatusCode::NO_CONTENT);

    let sale: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(
            app(pool.clone())
                .oneshot(
                    with_session("GET", &format!("/api/v1/sales/{sale_id}"), &cookie)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .into_body(),
            65536,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(sale["customer_id"], serde_json::json!(customer));
    assert_eq!(sale["customer_name"], "Ana Pérez");

    // Clearing is an explicit null, not an omitted field.
    let put = app(pool.clone())
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{sale_id}/customer"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "customer_id": null }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put.status(), axum::http::StatusCode::NO_CONTENT);

    let sale: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(
            app(pool.clone())
                .oneshot(
                    with_session("GET", &format!("/api/v1/sales/{sale_id}"), &cookie)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .into_body(),
            65536,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(sale["customer_id"], serde_json::Value::Null);
    assert_eq!(sale["customer_name"], serde_json::Value::Null);
}

/// The errors are RFC 7807 problem+json with the agreed codes: 409 for a
/// closed sale or a deactivated customer, 404 for an unknown one.
#[sqlx::test]
async fn http_customer_route_errors_are_problem_json(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let inactive = seed_customer(&pool, "Viejo").await;
    customers::deactivate_customer(&pool, inactive)
        .await
        .unwrap();

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    complete(&pool, draft, actor, dec!(100)).await.unwrap();

    let cookie = login_cookie(&pool, &password).await;

    // A closed sale: 409.
    let closed = app(pool.clone())
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{draft}/customer"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "customer_id": null }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(closed.status(), axum::http::StatusCode::CONFLICT);
    let problem: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(closed.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        problem["detail"],
        "the sale is already closed and cannot be modified"
    );

    // Unknown customer: 404.
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    let unknown = app(pool.clone())
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{draft}/customer"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "customer_id": Uuid::now_v7() }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unknown.status(), axum::http::StatusCode::NOT_FOUND);

    // Deactivated customer: 409 with a readable detail.
    let inactive_put = app(pool.clone())
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{draft}/customer"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "customer_id": inactive }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inactive_put.status(), axum::http::StatusCode::CONFLICT);
    let problem: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(inactive_put.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        problem["detail"],
        "the customer is deactivated and cannot be attached to a sale"
    );
}

/// `customer_id` is required in the body: an omitted field is a truncated
/// payload, not a request to clear the customer. Reading it as "clear" would
/// detach a customer silently, and the cashier would find out on the ticket.
#[sqlx::test]
async fn an_omitted_customer_id_is_rejected_and_keeps_the_customer(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();

    let cookie = login_cookie(&pool, &password).await;
    let response = app(pool.clone())
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{draft}/customer"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        "an omitted customer_id is not a request to clear"
    );
    let problem: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        problem["detail"],
        "customer_id is required: send null to clear the sale's customer"
    );

    // The rejected request left the stored row untouched.
    assert_eq!(stored_customer_id(&pool, draft).await, Some(customer));
}

// --- On account --------------------------------------------------------

/// The customer's account balance, read through the ledger's own derived
/// view: the tests assert what the API would report, not a re-implementation
/// of the sum.
async fn account_balance(pool: &PgPool, customer: Uuid) -> Decimal {
    organox::customer_accounts::repository::account_position(pool, customer)
        .await
        .expect("account position")
        .balance
}

/// How many `sale_charge` entries one sale produced. The ledger's unique
/// partial index keeps this at one; the tests prove the completion wrote it.
async fn sale_charge_count(pool: &PgPool, sale: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*)
         FROM journal_lines jl
         JOIN journal_entries je ON je.id = jl.entry_id
         JOIN ledger_accounts la ON la.id = jl.account_id
         WHERE la.kind = 'customer_ar'
           AND jl.line_kind = 'charge'
           AND je.sale_id = $1",
    )
    .bind(sale)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn ledger_entry_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*)
         FROM journal_lines jl
         JOIN ledger_accounts la ON la.id = jl.account_id
         WHERE la.kind = 'customer_ar'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn stock_outflow_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM stock_movements WHERE reason = 'sale'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// POST the completion body the clients send. The on-account rules go
/// through HTTP on purpose: the `on_account` field, its default and the 422
/// mappings are part of what this change pins, not just the rule behind them.
async fn http_complete(
    pool: &PgPool,
    cookie: &str,
    sale: Uuid,
    body: serde_json::Value,
) -> axum::http::Response<axum::body::Body> {
    use tower::ServiceExt;
    app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{sale}/complete"), cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// The `detail` of a rejected completion, as the client reads it.
async fn problem_detail(response: axum::http::Response<axum::body::Body>) -> String {
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    body["detail"].as_str().unwrap().to_string()
}

/// The common setup of the on-account tests: a cashier with a session, a
/// product at `price`, stock for ten units, and a draft holding one unit.
async fn draft_at_price(pool: &PgPool, price: Decimal) -> (Uuid, Uuid, Uuid, String) {
    let (actor, password) = seed_user_with_password(pool, "cashier", Role::Owner).await;
    let product = seed_product(pool, "Flour", price).await;
    stock(pool, actor, product, dec!(10)).await;
    let (draft, _) = sales::open_draft(pool, actor).await.unwrap();
    sales::add_item(pool, draft, product, dec!(1))
        .await
        .unwrap();
    let cookie = login_cookie(pool, &password).await;
    (actor, draft, product, cookie)
}

/// Part in a wallet, part on account: one wallet movement for the 40, one
/// ledger charge for the 60, one stock deduction — all from one completion.
#[sqlx::test]
async fn a_sale_can_be_completed_with_part_on_account(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    let method = cash(&pool).await;
    let wallet = wallet_for(&pool, method).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [ { "payment_method_id": method, "amount": "40.00" } ],
            "on_account": "60.00"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["sale_id"], serde_json::json!(draft));
    assert_eq!(body["total"], "100.00");

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Completed);

    // The wallet took 40, the account took 60, the stock left once.
    assert_eq!(wallet_balance(&pool, wallet).await, dec!(40.00));
    assert_eq!(account_balance(&pool, customer).await, dec!(60.00));
    assert_eq!(sale_charge_count(&pool, draft).await, 1);
    assert_eq!(current_stock(&pool, product).await, dec!(9));
    assert_eq!(stock_outflow_count(&pool).await, 1);
}

/// The whole total on account: no wallet is touched at all, because no money
/// entered one; the account is the only record that the sale is owed.
#[sqlx::test]
async fn a_sale_can_be_completed_entirely_on_account(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [], "on_account": "100.00" }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Completed);
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(account_balance(&pool, customer).await, dec!(100.00));
    assert_eq!(sale_charge_count(&pool, draft).await, 1);
    assert_eq!(current_stock(&pool, product).await, dec!(9));
}

/// Debt needs a debtor: an on-account part on an anonymous draft is rejected
/// with nothing written.
#[sqlx::test]
async fn a_sale_on_account_needs_a_customer(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [], "on_account": "100.00" }),
    )
    .await;
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        problem_detail(response).await,
        "an on-account amount needs a customer on the sale"
    );

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);
}

/// Credit is extended only to customers the registry still vouches for: a
/// customer deactivated before the checkout blocks the on-account part — and
/// only that part, the cash-only case is pinned by
/// `a_customer_deactivated_mid_draft_does_not_block_checkout`.
#[sqlx::test]
async fn a_sale_on_account_needs_an_active_customer(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    customers::deactivate_customer(&pool, customer)
        .await
        .unwrap();

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [], "on_account": "100.00" }),
    )
    .await;
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        problem_detail(response).await,
        "an on-account amount needs an active customer"
    );

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);
    assert_eq!(account_balance(&pool, customer).await, Decimal::ZERO);
}

/// 40 in a wallet and 30 on account do not cover a total of 100: the
/// invariant is exact, and its rejection leaves nothing behind.
#[sqlx::test]
async fn on_account_and_payments_must_add_up_to_the_total(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    let method = cash(&pool).await;
    let wallet = wallet_for(&pool, method).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [ { "payment_method_id": method, "amount": "40.00" } ],
            "on_account": "30.00"
        }),
    )
    .await;
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        problem_detail(response).await,
        "the payments and the on-account amount add up to 70.00, but the sale total is 100.00"
    );

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
    assert_eq!(wallet_balance(&pool, wallet).await, Decimal::ZERO);
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);
}

/// More on account than the sale costs is a mismatch, not credit: the
/// invariant has no room for a part larger than the whole.
#[sqlx::test]
async fn on_account_cannot_exceed_the_total(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [], "on_account": "120.00" }),
    )
    .await;
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        problem_detail(response).await,
        "the payments and the on-account amount add up to 120.00, but the sale total is 100.00"
    );

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);
    assert_eq!(account_balance(&pool, customer).await, Decimal::ZERO);
}

/// Three decimals are rejected instead of silently rounded — the same rule a
/// payment with three decimals follows. Charging 10.005 as 10.00 would change
/// what the client asked for.
#[sqlx::test]
async fn an_on_account_with_three_decimals_is_rejected(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [], "on_account": "10.005" }),
    )
    .await;
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        problem_detail(response).await,
        "the on-account amount has more than 2 decimal places"
    );

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);
    assert_eq!(account_balance(&pool, customer).await, Decimal::ZERO);
}

/// A zero total keeps completing with no payments and no on-account part;
/// a positive on-account amount can never satisfy the invariant against a
/// total of zero.
#[sqlx::test]
async fn a_zero_total_sale_needs_no_on_account(pool: PgPool) {
    let (actor, draft, product, cookie) = draft_at_price(&pool, Decimal::ZERO).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [], "on_account": "0" }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(current_stock(&pool, product).await, dec!(9));
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);

    // The same cashier's next draft: owing anything against a zero total is a
    // mismatch by construction.
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [], "on_account": "1.00" }),
    )
    .await;
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        problem_detail(response).await,
        "the payments and the on-account amount add up to 1.00, but the sale total is 0.00"
    );

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(9));
    // Only the first, accepted sale deducted stock.
    assert_eq!(stock_outflow_count(&pool).await, 1);
    assert_eq!(ledger_entry_count(&pool).await, 0);
}

/// A negative on-account amount is the only way 105 collected at the till can
/// balance a total of 100. It would leave the sale over-collected with nothing
/// in the ledger explaining the surplus, so the guard has to refuse it before
/// any write.
#[sqlx::test]
async fn a_negative_on_account_is_rejected(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    let method = cash(&pool).await;
    let wallet = wallet_for(&pool, method).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [ { "payment_method_id": method, "amount": "105.00" } ],
            "on_account": "-5.00"
        }),
    )
    .await;

    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        problem_detail(response).await,
        "the on-account amount cannot be negative"
    );

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
    assert_eq!(wallet_balance(&pool, wallet).await, Decimal::ZERO);
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);
    assert_eq!(account_balance(&pool, customer).await, Decimal::ZERO);
}

/// The on-account charge waits for the customer's advisory lock, and that wait
/// is bounded. A collection in flight must not turn a checkout into a request
/// that hangs forever: the register gets a retryable 409 instead.
#[sqlx::test]
async fn a_busy_customer_account_answers_409(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();

    // Another connection holds the account the way a collection in flight does.
    let mut holder = pool.begin().await.unwrap();
    organox::customer_accounts::repository::lock_customer(&mut holder, customer)
        .await
        .unwrap();

    let response = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        http_complete(
            &pool,
            &cookie,
            draft,
            serde_json::json!({ "payments": [], "on_account": "100.00" }),
        ),
    )
    .await
    .expect("the completion never answered: the lock wait is not bounded");

    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    assert_eq!(
        problem_detail(response).await,
        "the customer account is busy, retry"
    );

    holder.rollback().await.unwrap();

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);
    assert_eq!(account_balance(&pool, customer).await, Decimal::ZERO);
}

/// The mismatch detail is part of the contract. A completion that never used
/// the account has to keep the sentence it always answered with: a change that
/// claims `on_account = 0` behaves as before must not quietly rewrite it.
#[sqlx::test]
async fn a_cash_only_mismatch_keeps_its_original_message(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let method = cash(&pool).await;
    let wallet = wallet_for(&pool, method).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [ { "payment_method_id": method, "amount": "90.00" } ] }),
    )
    .await;

    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        problem_detail(response).await,
        "the payments do not add up to the sale total"
    );

    assert_eq!(
        sales::get(&pool, draft).await.unwrap().status,
        SaleStatus::Draft
    );
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(wallet_balance(&pool, wallet).await, Decimal::ZERO);
    assert_eq!(payment_movement_count(&pool).await, 0);
}

// --- The credit limit ---------------------------------------------------

/// The limit is a hard ceiling, not a warning: an on-account part that does
/// not fit is refused whole, with `409` naming the credit that remains — the
/// same status the stock rejection uses, because both are "retry with less".
#[sqlx::test]
async fn an_on_account_amount_beyond_the_limit_answers_409(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer_with_limit(&pool, "Ana Pérez", Some(dec!(40.00))).await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    let method = cash(&pool).await;
    let wallet = wallet_for(&pool, method).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [ { "payment_method_id": method, "amount": "40.00" } ],
            "on_account": "60.00"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    assert_eq!(
        problem_detail(response).await,
        "the on-account amount exceeds the 40.00 the customer still has available"
    );

    // Rejected whole: the sale never closed, the stock never left, no wallet
    // saw money and the ledger holds no charge.
    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
    assert_eq!(wallet_balance(&pool, wallet).await, Decimal::ZERO);
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);
    assert_eq!(account_balance(&pool, customer).await, Decimal::ZERO);
}

/// `0` is a limit, not the absence of one: the customer may still buy, but
/// everything the sale costs has to be collected at the till.
#[sqlx::test]
async fn a_customer_with_a_zero_limit_cannot_buy_on_account(pool: PgPool) {
    let (_actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer_with_limit(&pool, "Ana Pérez", Some(Decimal::ZERO)).await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [], "on_account": "100.00" }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    assert_eq!(
        problem_detail(response).await,
        "the on-account amount exceeds the 0.00 the customer still has available"
    );

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
    assert_eq!(stock_outflow_count(&pool).await, 0);
    assert_eq!(payment_movement_count(&pool).await, 0);
    assert_eq!(ledger_entry_count(&pool).await, 0);

    // Cash only, not "no sales": the same draft completes the moment the
    // till collects it in full.
    let method = cash(&pool).await;
    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({ "payments": [ { "payment_method_id": method, "amount": "100.00" } ] }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(current_stock(&pool, product).await, dec!(9));
    // Option A: registered cash sale posts both charge (+100) and receipt (-100) -> net balance 0.
    assert_eq!(ledger_entry_count(&pool).await, 2);
    assert_eq!(account_balance(&pool, customer).await, Decimal::ZERO);
}

/// The ceiling counts the balance the customer already carries, so it is on
/// total exposure, never on the single sale: owing 60 of a 100 limit leaves
/// 40, and a second sale that asks for 50 on account is refused.
#[sqlx::test]
async fn the_credit_limit_counts_the_debt_the_customer_already_has(pool: PgPool) {
    let (actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer_with_limit(&pool, "Ana Pérez", Some(dec!(100.00))).await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    let method = cash(&pool).await;

    // The first sale leaves 60 owed: it fits, and the account says so.
    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [ { "payment_method_id": method, "amount": "40.00" } ],
            "on_account": "60.00"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(account_balance(&pool, customer).await, dec!(60.00));

    // A second sale on the same account: 50 more would put the exposure at
    // 110 against the 100 limit.
    let (second, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, second, product, dec!(1))
        .await
        .unwrap();
    sales::set_customer(&pool, second, Some(customer))
        .await
        .unwrap();

    let response = http_complete(
        &pool,
        &cookie,
        second,
        serde_json::json!({ "payments": [], "on_account": "100.00" }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    assert_eq!(
        problem_detail(response).await,
        "the on-account amount exceeds the 40.00 the customer still has available"
    );

    // Only the first sale's trace is in the books (charge + immediate payment = 2 lines).
    let sale = sales::get(&pool, second).await.unwrap();
    assert_eq!(sale.status, SaleStatus::Draft);
    assert_eq!(current_stock(&pool, product).await, dec!(9));
    assert_eq!(stock_outflow_count(&pool).await, 1);
    assert_eq!(ledger_entry_count(&pool).await, 2);
    assert_eq!(account_balance(&pool, customer).await, dec!(60.00));
}

// --- Credit application ------------------------------------------------

/// Collect money into the customer's account through the collection service,
/// with no allocation: the money lands as usable credit, the state every
/// apply-credit test starts from, written the way the route that owns the
/// rule writes it. Two calls are two receipts with two `created_at` moments,
/// which is what makes one of them the older.
async fn grant_credit(pool: &PgPool, actor: Uuid, customer: Uuid, amount: Decimal) -> Uuid {
    let method = cash(pool).await;
    organox::customer_accounts::service::collect(
        pool,
        customer,
        organox::customer_accounts::service::CollectInput {
            payment_method_id: method,
            amount,
            allocations: &[],
            idempotency_key: None,
            reference_number: None,
            note: None,
            actor,
        },
    )
    .await
    .expect("collection")
    .entry_id
}

/// The JSON body of a completed sale's response.
async fn completed_body(response: axum::http::Response<axum::body::Body>) -> serde_json::Value {
    serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap()
}

/// What one sale still owes, read through the ledger's own derived list: the
/// tests assert what the API would report, not a re-implementation of the sum.
async fn sale_outstanding(pool: &PgPool, customer: Uuid, sale: Uuid) -> Decimal {
    organox::customer_accounts::repository::outstanding_by_sale(pool, customer)
        .await
        .expect("debts")
        .into_iter()
        .find(|debt| debt.sale_id == sale)
        .map(|debt| debt.outstanding)
        .unwrap_or(Decimal::ZERO)
}

/// The customer's usable credit, read through the ledger's own derived view.
async fn usable_credit(pool: &PgPool, customer: Uuid) -> Decimal {
    organox::customer_accounts::repository::account_position(pool, customer)
        .await
        .expect("account position")
        .available_credit
}

/// The prior-credit allocations one sale received (excluding the sale's own immediate till payments).
async fn allocations_for_sale(pool: &PgPool, sale: Uuid) -> Vec<(Uuid, Decimal)> {
    sqlx::query_as(
        "SELECT la.source_line_id, la.amount
         FROM ledger_allocations la
         JOIN journal_lines sl ON sl.id = la.source_line_id
         JOIN journal_entries se ON se.id = sl.entry_id
         JOIN journal_lines tl ON tl.id = la.target_line_id
         JOIN journal_entries tl_je ON tl_je.id = tl.entry_id
         WHERE tl_je.sale_id = $1
           AND se.entry_type <> 'sale_completion'
         ORDER BY la.created_at ASC, la.id ASC",
    )
    .bind(sale)
    .fetch_all(pool)
    .await
    .expect("allocations")
}

/// A customer holding credit must not be asked for cash: the completion
/// spends it on the sale automatically, and the response says how much. What
/// the credit did not cover is the debt the sale adds.
#[sqlx::test]
async fn a_sale_applies_the_customers_credit_before_asking_for_cash(pool: PgPool) {
    let (actor, draft, _product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    grant_credit(&pool, actor, customer, dec!(50.00)).await;
    let method = cash(&pool).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [ { "payment_method_id": method, "amount": "40.00" } ],
            "on_account": "60.00"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = completed_body(response).await;
    assert_eq!(body["credit_applied"], "50.00");

    // The credit paid 50 of the 60 on account: the sale keeps owing 10, the
    // balance says the same 10, and one allocation row explains it.
    assert_eq!(sale_outstanding(&pool, customer, draft).await, dec!(10.00));
    assert_eq!(account_balance(&pool, customer).await, dec!(10.00));
    let allocations = allocations_for_sale(&pool, draft).await;
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0].1, dec!(50.00));
}

/// The application is oldest receipt first: with two receipts holding
/// unapplied money, a sale that consumes only part of the older one touches
/// nothing of the newer.
#[sqlx::test]
async fn credit_is_applied_oldest_receipt_first(pool: PgPool) {
    let (actor, draft, _product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    let older = grant_credit(&pool, actor, customer, dec!(50.00)).await;
    let newer = grant_credit(&pool, actor, customer, dec!(50.00)).await;
    let method = cash(&pool).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [ { "payment_method_id": method, "amount": "70.00" } ],
            "on_account": "30.00"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = completed_body(response).await;
    assert_eq!(body["credit_applied"], "30.00");

    // The whole application came from the older receipt; the newer one keeps
    // every cent it collected.
    let allocations = allocations_for_sale(&pool, draft).await;
    assert_eq!(
        allocations.len(),
        1,
        "the application split across receipts nobody ordered"
    );
    assert_eq!(allocations[0], (older, dec!(30.00)));
    let newer_allocations: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ledger_allocations WHERE source_line_id = $1")
            .bind(newer)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        newer_allocations, 0,
        "the newer receipt paid before the older"
    );

    // 100 collected, 30 charged and paid by the credit: 70 of the collected
    // money is still usable, and the sale owes nothing.
    assert_eq!(usable_credit(&pool, customer).await, dec!(70.00));
    assert_eq!(
        sale_outstanding(&pool, customer, draft).await,
        Decimal::ZERO
    );
}

/// The credit stops at what the sale owes: applying more than the on-account
/// part would eat credit the customer keeps for the next purchase, so the
/// difference stays usable.
#[sqlx::test]
async fn credit_application_stops_at_what_the_sale_owes(pool: PgPool) {
    let (actor, draft, _product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    grant_credit(&pool, actor, customer, dec!(80.00)).await;
    let method = cash(&pool).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [ { "payment_method_id": method, "amount": "40.00" } ],
            "on_account": "60.00"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = completed_body(response).await;
    assert_eq!(body["credit_applied"], "60.00");

    // The credit covered the whole on-account part; the 20 it did not need
    // are still the customer's, and the sale owes nothing.
    assert_eq!(usable_credit(&pool, customer).await, dec!(20.00));
    assert_eq!(
        sale_outstanding(&pool, customer, draft).await,
        Decimal::ZERO
    );
    assert_eq!(account_balance(&pool, customer).await, dec!(-20.00));
}

/// A customer without credit changes nothing about the flow: the on-account
/// part is the whole debt, and no allocation row explains any of it away.
#[sqlx::test]
async fn a_sale_without_available_credit_applies_nothing(pool: PgPool) {
    let (_actor, draft, _product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    let method = cash(&pool).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [ { "payment_method_id": method, "amount": "40.00" } ],
            "on_account": "60.00"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = completed_body(response).await;
    assert_eq!(body["credit_applied"], "0.00");

    assert!(
        allocations_for_sale(&pool, draft).await.is_empty(),
        "credit was invented for a customer who holds none"
    );
    assert_eq!(account_balance(&pool, customer).await, dec!(60.00));
    assert_eq!(sale_outstanding(&pool, customer, draft).await, dec!(60.00));
}

// --- Closed-sale immutability & concurrent item-mutation races (#94) -----

/// Completed sales and their `sale_items` must be immutable at the database
/// level so no stray query or bug can alter a completed sale's lines or total
/// after the fact.
#[sqlx::test]
async fn closed_sales_and_their_items_are_immutable_in_db(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let flour = seed_product(&pool, "Flour", dec!(100.00)).await;
    let sugar = seed_product(&pool, "Sugar", dec!(50.00)).await;
    stock(&pool, actor, flour, dec!(10)).await;
    stock(&pool, actor, sugar, dec!(10)).await;

    // 1. Completed sale with one item.
    let (completed, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, completed, flour, dec!(1))
        .await
        .unwrap();
    complete(&pool, completed, actor, dec!(100.00))
        .await
        .unwrap();

    // Another open draft to test cross-sale item reassignment.
    let (open_draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, open_draft, sugar, dec!(1))
        .await
        .unwrap();

    let completed_item_id: Uuid =
        sqlx::query_scalar("SELECT id FROM sale_items WHERE sale_id = $1")
            .bind(completed)
            .fetch_one(&pool)
            .await
            .unwrap();
    let draft_item_id: Uuid = sqlx::query_scalar("SELECT id FROM sale_items WHERE sale_id = $1")
        .bind(open_draft)
        .fetch_one(&pool)
        .await
        .unwrap();

    // Direct mutations on the completed sale row are rejected.
    let err = sqlx::query("UPDATE sales SET total = 999.00 WHERE id = $1")
        .bind(completed)
        .execute(&pool)
        .await
        .expect_err("DB must reject updating a completed sale");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("DELETE FROM sales WHERE id = $1")
        .bind(completed)
        .execute(&pool)
        .await
        .expect_err("DB must reject deleting a completed sale");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    // Direct mutations on sale_items belonging to the completed sale are rejected.
    let err = sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(completed)
    .bind(sugar)
    .bind(dec!(2))
    .bind(dec!(50.00))
    .execute(&pool)
    .await
    .expect_err("DB must reject inserting an item into a completed sale");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("UPDATE sale_items SET quantity = 5 WHERE id = $1")
        .bind(completed_item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject updating an item on a completed sale");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("DELETE FROM sale_items WHERE id = $1")
        .bind(completed_item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject deleting an item from a completed sale");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    // Reassigning an item into or out of a completed sale is also rejected.
    let err = sqlx::query("UPDATE sale_items SET sale_id = $1 WHERE id = $2")
        .bind(completed)
        .bind(draft_item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject moving an item into a completed sale");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    let err = sqlx::query("UPDATE sale_items SET sale_id = $1 WHERE id = $2")
        .bind(open_draft)
        .bind(completed_item_id)
        .execute(&pool)
        .await
        .expect_err("DB must reject moving an item out of a completed sale");
    assert!(
        err.to_string().contains("immutable"),
        "unexpected error: {err}"
    );

    // Completed sale remains completely intact.
    let stored_total: Decimal = sqlx::query_scalar("SELECT total FROM sales WHERE id = $1")
        .bind(completed)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored_total, dec!(100.00));
    let completed_sale = sales::get(&pool, completed).await.unwrap();
    assert_eq!(completed_sale.items.len(), 1);
    assert_eq!(completed_sale.items[0].quantity, dec!(1));

    // 2. Discarding the open draft physically deletes it and cascades its items.
    sales::cancel(&pool, open_draft).await.unwrap();
    assert!(matches!(
        sales::get(&pool, open_draft).await,
        Err(SalesError::NotFound)
    ));
    let discarded_items: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sale_items WHERE sale_id = $1")
            .bind(open_draft)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(discarded_items, 0);
}

/// Edge cases for the DB immutability triggers: draft deletion with items
/// cascades via `ON DELETE CASCADE`, non-existent `sale_id` still surfaces FK
/// violation `23503`, `ON CONFLICT DO UPDATE` and status reopen are rejected,
/// and a raw `sale_items` write racing with completion serializes via
/// `FOR SHARE`.
#[sqlx::test]
async fn sales_immutability_trigger_edge_cases(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let flour = seed_product(&pool, "Flour", dec!(100.00)).await;
    let sugar = seed_product(&pool, "Sugar", dec!(50.00)).await;
    stock(&pool, actor, flour, dec!(10)).await;

    // 1. Deleting a draft sale with items succeeds and cascades its items.
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, flour, dec!(1)).await.unwrap();
    sqlx::query("DELETE FROM sales WHERE id = $1")
        .bind(draft)
        .execute(&pool)
        .await
        .expect("deleting a draft sale with items must cascade and succeed");
    let remaining_items: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sale_items WHERE sale_id = $1")
            .bind(draft)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining_items, 0);

    // 2. Non-existent sale_id still surfaces standard FK violation (23503).
    let err = sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(flour)
    .bind(dec!(1))
    .bind(dec!(100.00))
    .execute(&pool)
    .await
    .expect_err("non-existent sale_id must fail FK check");
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23503")
    );

    // 3. ON CONFLICT DO UPDATE and status reopen on a completed sale are rejected.
    let (completed, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, completed, flour, dec!(1))
        .await
        .unwrap();
    complete(&pool, completed, actor, dec!(100.00))
        .await
        .unwrap();

    let upsert_err = sqlx::query(
        "INSERT INTO sale_items
            (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
         VALUES ($1, $2, $3, 'Product', NULL, 'unit', $4, $5)
         ON CONFLICT (sale_id, product_id) DO UPDATE
         SET quantity = sale_items.quantity + EXCLUDED.quantity",
    )
    .bind(Uuid::now_v7())
    .bind(completed)
    .bind(flour)
    .bind(dec!(1))
    .bind(dec!(100.00))
    .execute(&pool)
    .await
    .expect_err("ON CONFLICT DO UPDATE on completed sale must be rejected");
    assert!(upsert_err.to_string().contains("immutable"));

    let reopen_err = sqlx::query("UPDATE sales SET status = 'draft' WHERE id = $1")
        .bind(completed)
        .execute(&pool)
        .await
        .expect_err("reopening a completed sale must be rejected");
    assert!(reopen_err.to_string().contains("immutable"));

    // 4. Raw sale_items INSERT racing with completion serializes via the
    //    trigger's FOR SHARE lock and fails after commit.
    let (closing, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, closing, flour, dec!(1))
        .await
        .unwrap();

    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE sales
         SET status = 'completed', doc_number = nextval('public.sales_doc_number_seq'),
             total = 100.00, completed_at = now()
         WHERE id = $1 AND status = 'draft'",
    )
    .bind(closing)
    .execute(&mut *tx)
    .await
    .unwrap();

    let pool_clone = pool.clone();
    let raw_insert = tokio::spawn(async move {
        sqlx::query(
            "INSERT INTO sale_items
                (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
             VALUES ($1, $2, $3, 'Product', NULL, 'unit', $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(closing)
        .bind(sugar)
        .bind(dec!(1))
        .bind(dec!(50.00))
        .execute(&pool_clone)
        .await
    });

    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    tx.commit().await.unwrap();

    let race_err = raw_insert
        .await
        .unwrap()
        .expect_err("raw sale_items INSERT racing with completion must fail after commit");
    assert!(race_err.to_string().contains("immutable"));
}

/// Deterministic reproduction of the check-then-act race (#94): while a
/// completion transaction holds `FOR UPDATE` on `sales`, concurrent
/// `add_item`, `set_item_quantity`, and `remove_item` calls must block on the
/// row lock instead of reading `status = 'draft'` unlocked and mutating the
/// sale after completion commits.
#[sqlx::test]
async fn item_mutations_serialize_with_completion_lock(pool: PgPool) {
    let actor = seed_user(&pool).await;
    let flour = seed_product(&pool, "Flour", dec!(100.00)).await;
    let sugar = seed_product(&pool, "Sugar", dec!(50.00)).await;
    stock(&pool, actor, flour, dec!(20)).await;
    stock(&pool, actor, sugar, dec!(20)).await;

    for mode in ["add_item", "set_item_quantity", "remove_item"] {
        let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
        sales::add_item(&pool, draft, flour, dec!(1)).await.unwrap();

        // Hold `FOR UPDATE` on the draft, mirroring `sales::repository::complete`
        // between its row lock and its final `UPDATE sales SET status = 'completed'`.
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM sales WHERE id = $1 FOR UPDATE")
            .bind(draft)
            .fetch_one(&mut *tx)
            .await
            .unwrap();

        let pool_clone = pool.clone();
        let mutation = tokio::spawn(async move {
            match mode {
                "add_item" => sales::add_item(&pool_clone, draft, sugar, dec!(2)).await,
                "set_item_quantity" => {
                    sales::set_item_quantity(&pool_clone, draft, flour, dec!(5)).await
                }
                "remove_item" => sales::remove_item(&pool_clone, draft, flour).await,
                _ => unreachable!(),
            }
        });

        // Give the concurrent item mutation time to reach its status check.
        // Without `FOR UPDATE`, it passes the unlocked status read and writes
        // to `sale_items` before this transaction closes the sale.
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        sqlx::query(
            "UPDATE sales
             SET status = 'completed', doc_number = nextval('public.sales_doc_number_seq'),
                 total = $2, completed_by = $3, completed_at = now()
             WHERE id = $1",
        )
        .bind(draft)
        .bind(dec!(100.00))
        .bind(actor)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let err = mutation
            .await
            .unwrap()
            .expect_err(&format!("{mode} must fail after completion commits"));
        assert!(
            matches!(err, SalesError::NotEditable),
            "{mode} returned {err:?}, expected NotEditable"
        );

        let sale = sales::get(&pool, draft).await.unwrap();
        assert_eq!(sale.status, SaleStatus::Completed);
        assert_eq!(sale.items.len(), 1, "{mode} mutated completed sale items");
        assert_eq!(sale.items[0].product_id, flour);
        assert_eq!(sale.items[0].quantity, dec!(1));
        assert_eq!(sale.total(), dec!(100.00));

        let stored_total: Decimal = sqlx::query_scalar("SELECT total FROM sales WHERE id = $1")
            .bind(draft)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            stored_total,
            dec!(100.00),
            "{mode} overwrote completed sales.total"
        );
    }
}

/// Racing HTTP item mutations (`POST /items`, `PUT /items/{product_id}`,
/// `DELETE /items/{product_id}`) against `POST /complete` must never leave a
/// completed sale whose items or `total` diverge from its recorded payments and
/// stock movements.
#[sqlx::test]
async fn concurrent_http_item_mutations_and_complete_preserve_invariants(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let flour = seed_product(&pool, "Flour", dec!(100.00)).await;
    let sugar = seed_product(&pool, "Sugar", dec!(50.00)).await;
    stock(&pool, actor, flour, dec!(50)).await;
    stock(&pool, actor, sugar, dec!(50)).await;
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;

    let mut completed_rounds = 0_u32;
    for round in 0..6 {
        let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
        sales::add_item(&pool, draft, flour, dec!(1)).await.unwrap();

        let complete_req = http_complete(
            &pool,
            &cookie,
            draft,
            serde_json::json!({
                "payments": [{ "payment_method_id": method, "amount": "100.00" }]
            }),
        );

        let mutate_req = async {
            let req = match round % 3 {
                0 => with_session("POST", &format!("/api/v1/sales/{draft}/items"), &cookie)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::json!({
                            "product_id": sugar,
                            "quantity": "1"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
                1 => with_session(
                    "PUT",
                    &format!("/api/v1/sales/{draft}/items/{flour}"),
                    &cookie,
                )
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "quantity": "2" }).to_string(),
                ))
                .unwrap(),
                _ => with_session(
                    "DELETE",
                    &format!("/api/v1/sales/{draft}/items/{flour}"),
                    &cookie,
                )
                .body(axum::body::Body::empty())
                .unwrap(),
            };
            app(pool.clone()).oneshot(req).await.unwrap()
        };

        let (complete_res, mutate_res) = tokio::join!(complete_req, mutate_req);
        let complete_status = complete_res.status();
        let mutate_status = mutate_res.status();

        assert!(
            !complete_status.is_server_error(),
            "round {round}: complete returned 5xx: {complete_status}"
        );
        assert!(
            !mutate_status.is_server_error(),
            "round {round}: item mutation returned 5xx: {mutate_status}"
        );

        let sale = sales::get(&pool, draft).await.unwrap();
        let stored_total: Decimal =
            sqlx::query_scalar("SELECT COALESCE(total, 0) FROM sales WHERE id = $1")
                .bind(draft)
                .fetch_one(&pool)
                .await
                .unwrap();

        if complete_status == axum::http::StatusCode::OK {
            completed_rounds += 1;
            // Completion won: the mutation must have been rejected with 409,
            // and items, stored total, payments, and stock must all match 100.00.
            assert_eq!(
                mutate_status,
                axum::http::StatusCode::CONFLICT,
                "round {round}: mutation succeeded on a completed sale"
            );
            assert_eq!(sale.status, SaleStatus::Completed);
            assert_eq!(sale.items.len(), 1);
            assert_eq!(sale.items[0].product_id, flour);
            assert_eq!(sale.items[0].quantity, dec!(1));
            assert_eq!(sale.total(), dec!(100.00));
            assert_eq!(stored_total, dec!(100.00));

            let paid: Decimal = sqlx::query_scalar(
                "SELECT COALESCE(SUM(jl.debit), 0)
                 FROM journal_lines jl
                 JOIN journal_entries je ON je.id = jl.entry_id
                 WHERE je.entry_type = 'sale_completion'
                   AND je.sale_id = $1
                   AND jl.line_kind = 'cash_leg'",
            )
            .bind(draft)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(paid, stored_total);
        } else {
            // Mutation won before completion: completion must have failed with
            // 422 (payment mismatch or empty sale), leaving the sale as a draft
            // with zero wallet movements.
            assert_eq!(
                complete_status,
                axum::http::StatusCode::UNPROCESSABLE_ENTITY
            );
            assert_eq!(mutate_status, axum::http::StatusCode::OK);
            assert_eq!(sale.status, SaleStatus::Draft);
            assert_eq!(stored_total, sale.total());

            let paid: Decimal = sqlx::query_scalar(
                "SELECT COALESCE(SUM(jl.debit), 0)
                 FROM journal_lines jl
                 JOIN journal_entries je ON je.id = jl.entry_id
                 WHERE je.entry_type = 'sale_completion'
                   AND je.sale_id = $1
                   AND jl.line_kind = 'cash_leg'",
            )
            .bind(draft)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(paid, Decimal::ZERO);

            // Clean up the open draft so the next round opens a fresh one.
            sales::cancel(&pool, draft).await.unwrap();
        }
    }

    // Stock deducted across all rounds matches completed sales exactly:
    // 1 unit of flour per completed round, 0 units of sugar ever deducted.
    assert_eq!(
        current_stock(&pool, flour).await,
        dec!(50) - Decimal::from(completed_rounds)
    );
    assert_eq!(current_stock(&pool, sugar).await, dec!(50));
}

#[sqlx::test]
async fn http_sale_complete_rejects_decimal_max_payments_without_panicking(pool: PgPool) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    let cookie = login_cookie(&pool, &password).await;
    let max = Decimal::MAX.to_string();

    // Two Decimal::MAX payments must return 422, never panic the task.
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/complete"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [
                            { "payment_method_id": method, "amount": max },
                            { "payment_method_id": method, "amount": max }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // on_account = Decimal::MAX must return 422, never panic.
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/complete"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [],
                        "on_account": max
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Two payments at numeric(14,2) ceiling whose sum exceeds numeric(14,2) -> 422.
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/complete"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [
                            { "payment_method_id": method, "amount": "999999999999.99" },
                            { "payment_method_id": method, "amount": "999999999999.99" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // paid + on_account crossing numeric(14,2) ceiling by 0.01 -> 422.
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/complete"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [
                            { "payment_method_id": method, "amount": "999999999999.99" }
                        ],
                        "on_account": "0.01"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Negative extreme on_account (Decimal::MIN) -> 422, no panic.
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/complete"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [],
                        "on_account": Decimal::MIN.to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Draft remains untouched.
    assert_eq!(
        sales::get(&pool, draft).await.unwrap().status,
        SaleStatus::Draft
    );
}

#[sqlx::test]
async fn http_sale_items_enforce_quantity_and_total_ceilings(pool: PgPool) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cheap = seed_product(&pool, "Bolt", dec!(1.00)).await;
    let pricey = seed_product(&pool, "Machinery", dec!(10000000.00)).await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    let cookie = login_cookie(&pool, &password).await;

    // Single quantity above numeric(12,3) -> 422.
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/items"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": cheap, "quantity": "1000000000" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Two adds of 600_000_000 sum to 1_200_000_000 > numeric(12,3) -> second returns 422, not 500.
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/items"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": cheap, "quantity": "600000000" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/items"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": cheap, "quantity": "600000000" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Valid quantity * valid price exceeding numeric(14,2) -> 422, not 500.
    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/items"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": pricey, "quantity": "200000" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // set_item_quantity that would push sale total over numeric(14,2) -> 422, not 500.
    sales::add_item(&pool, draft, pricey, dec!(1))
        .await
        .unwrap();
    let res = app(pool.clone())
        .oneshot(
            with_session(
                "PUT",
                &format!("/api/v1/sales/{draft}/items/{pricey}"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(Body::from(json!({ "quantity": "200000" }).to_string()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test]
async fn http_set_item_quantity_rejects_negative_and_excess_precision(pool: PgPool) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(2))
        .await
        .unwrap();
    let cookie = login_cookie(&pool, &password).await;

    // Negative quantity on PUT must return 422 and keep the line intact.
    let res = app(pool.clone())
        .oneshot(
            with_session(
                "PUT",
                &format!("/api/v1/sales/{draft}/items/{product}"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(Body::from(json!({ "quantity": "-1" }).to_string()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.item_count(), 1);
    assert_eq!(sale.items[0].quantity, dec!(2));

    // >3 decimal places on PUT and POST must return 422 and keep the line intact.
    for (method, uri, body) in [
        (
            "PUT",
            format!("/api/v1/sales/{draft}/items/{product}"),
            json!({ "quantity": "1.2345" }),
        ),
        (
            "POST",
            format!("/api/v1/sales/{draft}/items"),
            json!({ "product_id": product, "quantity": "1.2345" }),
        ),
    ] {
        let res = app(pool.clone())
            .oneshot(
                with_session(method, &uri, &cookie)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.item_count(), 1);
    assert_eq!(sale.items[0].quantity, dec!(2));

    // Quantity 0 on PUT still removes the line.
    let res = app(pool.clone())
        .oneshot(
            with_session(
                "PUT",
                &format!("/api/v1/sales/{draft}/items/{product}"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(Body::from(json!({ "quantity": "0" }).to_string()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(sale.item_count(), 0);
}

#[sqlx::test]
async fn midpoint_rounding_line_subtotals_and_frozen_total_stay_consistent(pool: PgPool) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let method = cash(&pool).await;

    // 1. Exact issue #103 repro: 1.500 * 1.07 = 1.605 (midpoint with even hundredths digit).
    //    Half-away-from-zero rounds 1.605 -> 1.61 across Postgres refresh_total, GET, and complete.
    let p_mid = seed_product(&pool, "Midpoint Flour", dec!(1.07)).await;
    assign_gram_unit(&pool, p_mid).await;
    stock(&pool, actor, p_mid, dec!(10)).await;
    let (draft1, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft1, p_mid, dec!(1.500))
        .await
        .unwrap();

    let db_total1: Decimal = sqlx::query_scalar("SELECT total FROM sales WHERE id = $1")
        .bind(draft1)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(db_total1, dec!(1.61));

    let res = app(pool.clone())
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{draft1}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["items"][0]["subtotal"], "1.61");
    assert_eq!(body["total"], "1.61");

    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft1}/complete"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method, "amount": "1.61" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let done: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(done["total"], "1.61");

    // 2. Two 0.500 * 1.01 = 0.505 lines: each line rounds half-away-from-zero to 0.51,
    //    and the document total equals the sum of rounded line subtotals (1.02) in DB and Rust.
    let p_a = seed_product(&pool, "Spice A", dec!(1.01)).await;
    let p_b = seed_product(&pool, "Spice B", dec!(1.01)).await;
    assign_gram_unit(&pool, p_a).await;
    assign_gram_unit(&pool, p_b).await;
    stock(&pool, actor, p_a, dec!(10)).await;
    stock(&pool, actor, p_b, dec!(10)).await;

    let (draft2, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft2, p_a, dec!(0.500))
        .await
        .unwrap();
    sales::add_item(&pool, draft2, p_b, dec!(0.500))
        .await
        .unwrap();

    let db_total2: Decimal = sqlx::query_scalar("SELECT total FROM sales WHERE id = $1")
        .bind(draft2)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(db_total2, dec!(1.02));

    let res = app(pool.clone())
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{draft2}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body2: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body2["items"][0]["subtotal"], "0.51");
    assert_eq!(body2["items"][1]["subtotal"], "0.51");
    assert_eq!(body2["total"], "1.02");

    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft2}/complete"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method, "amount": "1.02" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 3. Frozen sales.total: a historical completed sale whose stored total differs from
    //    the new line-sum formula must report its frozen sales.total rather than recomputing.
    let legacy_sale = Uuid::now_v7();
    sqlx::query("INSERT INTO sales (id, status, created_by) VALUES ($1, 'draft', $2)")
        .bind(legacy_sale)
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    for prod in [p_a, p_b] {
        sqlx::query(
            "INSERT INTO sale_items
                (id, sale_id, product_id, product_name, sku, unit_code, quantity, unit_price)
             VALUES ($1, $2, $3, 'Product', NULL, 'unit', 0.500, 1.01)",
        )
        .bind(Uuid::now_v7())
        .bind(legacy_sale)
        .bind(prod)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "UPDATE sales
         SET status = 'completed', doc_number = nextval('public.sales_doc_number_seq'),
             total = 1.01, completed_by = $2, completed_at = now()
         WHERE id = $1",
    )
    .bind(legacy_sale)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    let fetched = sales::get(&pool, legacy_sale).await.unwrap();
    assert_eq!(fetched.total(), dec!(1.01));
    let res = app(pool.clone())
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{legacy_sale}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let legacy_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(legacy_body["total"], "1.01");

    // GET /api/v1/sales (list_completed) must also preserve the frozen total.
    let res = app(pool.clone())
        .oneshot(
            with_session("GET", "/api/v1/sales", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let list_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let listed = list_body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"].as_str() == Some(legacy_sale.to_string().as_str()))
        .expect("legacy sale in list");
    assert_eq!(listed["total"], "1.01");

    // 4. MAX_AMOUNT boundary with half-away-from-zero midpoint: a draft already at
    //    MAX_AMOUNT (999_999_999_999.99) rejects (0.005 * 1.00 -> 0.01) with 422,
    //    and accepts (0.004 * 1.00 -> 0.00) keeping db_total == MAX_AMOUNT.
    let p_big1 = seed_product(&pool, "Big 1", dec!(999_999.99)).await;
    let p_big2 = seed_product(&pool, "Big 2", dec!(9_999.99)).await;
    let p_unit = seed_product(&pool, "Unit 1", dec!(1.00)).await;
    assign_gram_unit(&pool, p_unit).await;
    let (draft_cap, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft_cap, p_big1, dec!(1_000_000))
        .await
        .unwrap();
    sales::add_item(&pool, draft_cap, p_big2, dec!(1))
        .await
        .unwrap();

    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft_cap}/items"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": p_unit, "quantity": "0.005" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let res = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft_cap}/items"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": p_unit, "quantity": "0.004" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let db_cap: Decimal = sqlx::query_scalar("SELECT total FROM sales WHERE id = $1")
        .bind(draft_cap)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(db_cap, organox::money::MAX_AMOUNT);
}

#[sqlx::test]
async fn sale_due_date_defaults_override_tri_state_and_open_account_exposure(pool: PgPool) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    let (actor, draft, product, cookie) = draft_at_price(&pool, dec!(100)).await;
    let method = cash(&pool).await;

    // Customer with 15-day default payment term.
    let net15_customer = customers::create_customer(
        &pool,
        CreateCustomerInput {
            name: "Net 15 Customer".into(),
            tax_id: None,
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: Some(15),
        },
    )
    .await
    .unwrap();

    // 1. Attaching net15_customer auto-sets due_date = business_today + 15.
    let expected_today = organox::settings::repository::business_today(&pool)
        .await
        .unwrap();
    let expected_due = expected_today
        .checked_add_days(chrono::Days::new(15))
        .unwrap()
        .to_string();

    let res = app(pool.clone())
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{draft}/customer"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "customer_id": net15_customer }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    let res = app(pool.clone())
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{draft}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = completed_body(res).await;
    assert_eq!(body["due_date"], expected_due);

    // 2. PUT /sales/{id}/due-date overrides and clears on draft.
    let res = app(pool.clone())
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{draft}/due-date"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(json!({ "due_date": "2026-12-31" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    let sale = sales::get(&pool, draft).await.unwrap();
    assert_eq!(
        sale.due_date,
        Some(chrono::NaiveDate::from_ymd_opt(2026, 12, 31).unwrap())
    );

    // 3. Completing on account omitting due_date preserves 2026-12-31.
    let res = http_complete(
        &pool,
        &cookie,
        draft,
        json!({ "payments": [], "on_account": "100.00" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    // Closed sale refuses PUT /due-date with 409 Conflict.
    let res = app(pool.clone())
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{draft}/due-date"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(json!({ "due_date": "2027-01-01" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);

    // GET /sales list and GET /customers/{id}/account open_sales expose due_date.
    let res = app(pool.clone())
        .oneshot(
            with_session("GET", "/api/v1/sales", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let list = completed_body(res).await;
    assert_eq!(list["items"][0]["due_date"], "2026-12-31");

    let res = app(pool.clone())
        .oneshot(
            with_session(
                "GET",
                &format!("/api/v1/customers/{net15_customer}/account"),
                &cookie,
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let account = completed_body(res).await;
    assert_eq!(
        account["outstanding_sales"][0]["sale_id"],
        draft.to_string()
    );
    assert_eq!(account["outstanding_sales"][0]["due_date"], "2026-12-31");

    // 4. Complete tri-state: explicit null clears pre-filled due_date; explicit date overrides it.
    let (d2, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, d2, product, dec!(1)).await.unwrap();
    sales::set_customer(&pool, d2, Some(net15_customer))
        .await
        .unwrap();
    let res = http_complete(
        &pool,
        &cookie,
        d2,
        json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }],
            "due_date": null
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(sales::get(&pool, d2).await.unwrap().due_date, None);

    let (d3, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, d3, product, dec!(1)).await.unwrap();
    sales::set_customer(&pool, d3, Some(net15_customer))
        .await
        .unwrap();
    let res = http_complete(
        &pool,
        &cookie,
        d3,
        json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }],
            "due_date": "2027-02-14"
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        sales::get(&pool, d3).await.unwrap().due_date,
        Some(chrono::NaiveDate::from_ymd_opt(2027, 2, 14).unwrap())
    );
}

// --- Product units: whole-quantity rule on sale lines (S3/S4) ----------

/// Point a seeded product at the fractional `g` unit (migration 0016).
async fn assign_gram_unit(pool: &PgPool, product: Uuid) {
    let g: Uuid = "22222222-2222-4222-8222-222222222222".parse().unwrap();
    sqlx::query("UPDATE products SET unit_id = $1 WHERE id = $2")
        .bind(g)
        .bind(product)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test]
async fn http_fractional_sale_line_on_whole_unit_product_is_422(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let whole = seed_product(&pool, "Bottles", dec!(100)).await;
    let measured = seed_product(&pool, "Flour", dec!(100)).await;
    assign_gram_unit(&pool, measured).await;
    stock(&pool, actor, whole, dec!(10)).await;
    stock(&pool, actor, measured, dec!(10)).await;

    let (sale_id, _) = sales::open_draft(&pool, actor).await.unwrap();
    let router = app(pool.clone());

    let rejected = router
        .clone()
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{sale_id}/items"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "product_id": whole, "quantity": "1.5" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        rejected.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    let detail: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(rejected.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        detail["detail"].as_str().unwrap().contains("whole number"),
        "detail: {detail}"
    );
    // The rejected line left no trace in the draft.
    assert!(sales::get(&pool, sale_id).await.unwrap().items.is_empty());

    // The same fraction on a measured (`g`) product is accepted.
    let accepted = router
        .clone()
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{sale_id}/items"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "product_id": measured, "quantity": "1.5" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status(), axum::http::StatusCode::OK);

    let whole_added = router
        .clone()
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{sale_id}/items"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "product_id": whole, "quantity": "2" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(whole_added.status(), axum::http::StatusCode::OK);

    // Setting a fractional quantity on a whole-unit line is rejected too.
    let rejected_set = router
        .clone()
        .oneshot(
            with_session(
                "PUT",
                &format!("/api/v1/sales/{sale_id}/items/{whole}"),
                &cookie,
            )
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                serde_json::json!({ "quantity": "2.5" }).to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        rejected_set.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );

    // GET /sales/{id} carries each line's unit, so a reloaded draft can
    // apply the rule without the catalog.
    let fetched = router
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{sale_id}"), &cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fetched.status(), axum::http::StatusCode::OK);
    let sale: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(fetched.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    let by_product: std::collections::HashMap<String, serde_json::Value> = sale["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["product_id"].as_str().unwrap().to_string(), i.clone()))
        .collect();
    assert_eq!(by_product[&measured.to_string()]["unit"]["code"], "g");
    assert_eq!(
        by_product[&measured.to_string()]["unit"]["allows_fractional"],
        true
    );
    assert_eq!(by_product[&whole.to_string()]["unit"]["code"], "unit");
    assert_eq!(
        by_product[&whole.to_string()]["unit"]["allows_fractional"],
        false
    );
}

/// A product with no price cannot be charged. It is a product, not a service,
/// so the operator must get the real reason instead of the service message.
#[sqlx::test]
async fn http_selling_a_product_without_a_price_says_so(pool: PgPool) {
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let unpriced: uuid::Uuid = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO products (id, kind, name) VALUES ($1, 'product', 'No price')")
        .bind(unpriced)
        .execute(&pool)
        .await
        .expect("seed unpriced product");

    let (sale_id, _) = sales::open_draft(&pool, actor).await.unwrap();

    let rejected = app(pool.clone())
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{sale_id}/items"), &cookie)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({ "product_id": unpriced, "quantity": "1" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(
        rejected.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    let body = axum::body::to_bytes(rejected.into_body(), 65536)
        .await
        .unwrap();
    let detail: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let message = detail["detail"].as_str().unwrap();
    assert!(
        message.contains("no price"),
        "the operator must learn about the price, not about services: {message}"
    );
    assert!(!message.contains("service"), "{message}");
}

// --- Historical snapshots (S1) ------------------------------------------

async fn seed_customer_with_tax_id(pool: &PgPool, name: &str, tax_id: Option<&str>) -> Uuid {
    customers::create_customer(
        pool,
        CreateCustomerInput {
            name: name.to_string(),
            tax_id: tax_id.map(str::to_string),
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: None,
        },
    )
    .await
    .expect("customer")
}

async fn set_customer_tax_id(pool: &PgPool, id: Uuid, tax_id: &str) {
    customers::update_customer(
        pool,
        id,
        UpdateCustomerInput {
            name: None,
            tax_id: Some(tax_id.to_string()),
            email: None,
            phone: None,
            is_active: None,
            credit_limit: None,
            payment_term_days: None,
        },
    )
    .await
    .expect("set tax id");
}

async fn seed_product_with_sku(
    pool: &PgPool,
    name: &str,
    sku: Option<&str>,
    price: Decimal,
) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: sku.map(str::to_string),
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: None,
            price: Some(price),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("product")
}

async fn update_product_identity(pool: &PgPool, id: Uuid, name: Option<&str>, sku: Option<&str>) {
    catalog::update_product(
        pool,
        id,
        catalog::UpdateProductInput {
            sku: sku.map(str::to_string),
            barcode: None,
            name: name.map(str::to_string),
            description: None,
            cost: None,
            price: None,
            markup_percent: None,
            min_stock: None,
            max_stock: None,
            is_active: None,
        },
    )
    .await
    .expect("update product identity");
}

async fn assign_unit_by_code(pool: &PgPool, product: Uuid, code: &str) {
    sqlx::query(
        "UPDATE products
         SET unit_id = (SELECT id FROM product_units WHERE code = $1)
         WHERE id = $2",
    )
    .bind(code)
    .bind(product)
    .execute(pool)
    .await
    .expect("assign unit");
}

async fn stored_customer_tax_id(pool: &PgPool, sale: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT customer_tax_id FROM sales WHERE id = $1")
        .bind(sale)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored_item_snapshot(pool: &PgPool, sale: Uuid) -> (String, Option<String>, String) {
    sqlx::query_as("SELECT product_name, sku, unit_code FROM sale_items WHERE sale_id = $1")
        .bind(sale)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn http_sale_json(pool: &PgPool, cookie: &str, sale: Uuid) -> serde_json::Value {
    use tower::ServiceExt;
    let response = app(pool.clone())
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{sale}"), cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    completed_body(response).await
}

async fn http_sales_list_json(pool: &PgPool, cookie: &str) -> serde_json::Value {
    use tower::ServiceExt;
    let response = app(pool.clone())
        .oneshot(
            with_session("GET", "/api/v1/sales", cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    completed_body(response).await
}

/// Completed sales freeze the customer tax ID and each line's product name,
/// SKU and unit code; later catalog or customer edits never rewrite them.
#[sqlx::test]
async fn completed_sale_freezes_customer_tax_id_and_item_snapshots(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let customer = seed_customer_with_tax_id(&pool, "Ana Pérez", Some("TAX-OLD")).await;
    let product = seed_product_with_sku(&pool, "Flour", Some("SKU-OLD"), dec!(100)).await;
    assign_unit_by_code(&pool, product, "g").await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }]
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    assert_eq!(
        stored_customer_tax_id(&pool, draft).await.as_deref(),
        Some("TAX-OLD")
    );
    assert_eq!(
        stored_item_snapshot(&pool, draft).await,
        (
            "Flour".to_string(),
            Some("SKU-OLD".to_string()),
            "g".to_string()
        )
    );

    set_customer_tax_id(&pool, customer, "TAX-NEW").await;
    update_product_identity(&pool, product, Some("Harina"), Some("SKU-NEW")).await;
    assign_unit_by_code(&pool, product, "unit").await;

    let sale = http_sale_json(&pool, &cookie, draft).await;
    assert_eq!(sale["customer_name"], "Ana Pérez");
    assert_eq!(sale["customer_tax_id"], "TAX-OLD");
    assert_eq!(sale["items"][0]["product_name"], "Flour");
    assert_eq!(sale["items"][0]["product_sku"], "SKU-OLD");
    assert_eq!(sale["items"][0]["unit_code"], "g");
    assert_eq!(sale["items"][0]["unit"]["code"], "g");

    let list = http_sales_list_json(&pool, &cookie).await;
    let listed = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"].as_str() == Some(draft.to_string().as_str()))
        .expect("completed sale in list");
    assert_eq!(listed["customer_tax_id"], "TAX-OLD");
    assert_eq!(listed["items"][0]["product_name"], "Flour");
    assert_eq!(listed["items"][0]["product_sku"], "SKU-OLD");
    assert_eq!(listed["items"][0]["unit_code"], "g");
}

/// A NULL snapshot must stay NULL: adding a customer tax ID or product SKU
/// after completion does not retroactively appear on the closed sale.
#[sqlx::test]
async fn completed_sale_keeps_null_tax_id_and_sku_after_later_catalog_updates(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let customer = seed_customer_with_tax_id(&pool, "Ana Pérez", None).await;
    let product = seed_product_with_sku(&pool, "Flour", None, dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }]
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    assert_eq!(stored_customer_tax_id(&pool, draft).await, None);
    assert_eq!(
        stored_item_snapshot(&pool, draft).await,
        ("Flour".to_string(), None, "unit".to_string())
    );

    set_customer_tax_id(&pool, customer, "TAX-LATE").await;
    update_product_identity(&pool, product, None, Some("SKU-LATE")).await;

    let sale = http_sale_json(&pool, &cookie, draft).await;
    assert_eq!(sale["customer_tax_id"], serde_json::Value::Null);
    assert_eq!(sale["items"][0]["product_sku"], serde_json::Value::Null);
    assert_eq!(sale["items"][0]["product_name"], "Flour");
    assert_eq!(sale["items"][0]["unit_code"], "unit");

    let list = http_sales_list_json(&pool, &cookie).await;
    let listed = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"].as_str() == Some(draft.to_string().as_str()))
        .expect("completed sale in list");
    assert_eq!(listed["customer_tax_id"], serde_json::Value::Null);
    assert_eq!(listed["items"][0]["product_sku"], serde_json::Value::Null);
}

/// Drafts read live customer and catalog values; completion captures the
/// then-current values and freezes them.
#[sqlx::test]
async fn draft_reads_live_snapshots_and_completion_captures_them(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let customer = seed_customer_with_tax_id(&pool, "Ana Pérez", Some("TAX-OLD")).await;
    let product = seed_product_with_sku(&pool, "Flour", Some("SKU-OLD"), dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();

    set_customer_tax_id(&pool, customer, "TAX-NEW").await;
    update_product_identity(&pool, product, Some("Harina"), Some("SKU-NEW")).await;
    assign_unit_by_code(&pool, product, "g").await;

    assert_eq!(
        stored_item_snapshot(&pool, draft).await,
        (
            "Flour".to_string(),
            Some("SKU-OLD".to_string()),
            "unit".to_string()
        ),
        "add_item stores the catalog at add time; draft reads stay live"
    );
    assert_eq!(stored_customer_tax_id(&pool, draft).await, None);
    let sale = http_sale_json(&pool, &cookie, draft).await;
    assert_eq!(sale["customer_tax_id"], "TAX-NEW");
    assert_eq!(sale["items"][0]["product_name"], "Harina");
    assert_eq!(sale["items"][0]["product_sku"], "SKU-NEW");
    assert_eq!(sale["items"][0]["unit_code"], "g");
    assert_eq!(sale["items"][0]["unit"]["code"], "g");

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }]
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    assert_eq!(
        stored_customer_tax_id(&pool, draft).await.as_deref(),
        Some("TAX-NEW")
    );
    assert_eq!(
        stored_item_snapshot(&pool, draft).await,
        (
            "Harina".to_string(),
            Some("SKU-NEW".to_string()),
            "g".to_string()
        )
    );

    set_customer_tax_id(&pool, customer, "TAX-AFTER").await;
    update_product_identity(&pool, product, Some("After"), Some("SKU-AFTER")).await;
    let sale = http_sale_json(&pool, &cookie, draft).await;
    assert_eq!(sale["customer_tax_id"], "TAX-NEW");
    assert_eq!(sale["items"][0]["product_name"], "Harina");
    assert_eq!(sale["items"][0]["product_sku"], "SKU-NEW");
    assert_eq!(sale["items"][0]["unit_code"], "g");
}

// --- Completion idempotency (S4) ----------------------------------------

async fn sale_movement_count(pool: &PgPool, sale: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM stock_movements WHERE sale_id = $1")
        .bind(sale)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn sale_journal_entry_count(pool: &PgPool, sale: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE sale_id = $1")
        .bind(sale)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored_sale_idempotency_key(pool: &PgPool, sale: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT idempotency_key FROM sales WHERE id = $1")
        .bind(sale)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn sale_status(pool: &PgPool, sale: Uuid) -> String {
    sqlx::query_scalar("SELECT status::text FROM sales WHERE id = $1")
        .bind(sale)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A retried keyed completion returns the original response byte-for-byte
/// (IDs, totals, credit applied, timestamps) and never writes a second stock
/// movement, journal entry, or credit allocation — even after a later receipt
/// is allocated to the same sale.
#[sqlx::test]
async fn keyed_sale_completion_replays_without_duplicate_writes(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let flour = seed_product(&pool, "Flour", dec!(60)).await;
    let sugar = seed_product(&pool, "Sugar", dec!(40)).await;
    stock(&pool, actor, flour, dec!(10)).await;
    stock(&pool, actor, sugar, dec!(10)).await;
    let customer = seed_customer(&pool, "Ana Pérez").await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, flour, dec!(1)).await.unwrap();
    sales::add_item(&pool, draft, sugar, dec!(1)).await.unwrap();
    sales::set_customer(&pool, draft, Some(customer))
        .await
        .unwrap();
    grant_credit(&pool, actor, customer, dec!(50.00)).await;
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;

    let first_response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "40.00" }],
            "on_account": "60.00",
            "idempotency_key": "  sale-retry-1  "
        }),
    )
    .await;
    assert_eq!(first_response.status(), axum::http::StatusCode::OK);
    let first = completed_body(first_response).await;
    assert_eq!(first["total"], "100.00");
    assert_eq!(first["credit_applied"], "50.00");
    assert_eq!(
        stored_sale_idempotency_key(&pool, draft).await.as_deref(),
        Some("sale-retry-1"),
        "the key is stored trimmed"
    );

    // A later receipt allocated to the same sale charge line must not change
    // what completion's own credit_applied reported.
    organox::customer_accounts::service::collect(
        &pool,
        customer,
        organox::customer_accounts::service::CollectInput {
            payment_method_id: method,
            amount: dec!(10.00),
            allocations: &[(draft, dec!(10.00))],
            idempotency_key: None,
            reference_number: None,
            note: Some("later receipt"),
            actor,
        },
    )
    .await
    .expect("later receipt");

    let replay_response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "40.00" }],
            "on_account": "60.00",
            "idempotency_key": "sale-retry-1"
        }),
    )
    .await;
    assert_eq!(replay_response.status(), axum::http::StatusCode::OK);
    let replay = completed_body(replay_response).await;

    for field in [
        "sale_id",
        "total",
        "credit_applied",
        "movement_ids",
        "payment_movement_ids",
        "payment_id",
        "payment_doc_number",
        "completed_at",
    ] {
        assert_eq!(
            replay[field], first[field],
            "replayed field {field} must match the original completion"
        );
    }
    assert_eq!(
        replay["credit_applied"], "50.00",
        "later receipts must never inflate completion credit_applied"
    );
    assert_eq!(sale_movement_count(&pool, draft).await, 2);
    assert_eq!(sale_journal_entry_count(&pool, draft).await, 1);
    assert_eq!(current_stock(&pool, flour).await, dec!(9));
    assert_eq!(current_stock(&pool, sugar).await, dec!(9));
}

#[sqlx::test]
async fn repeating_sale_completion_without_matching_key_is_conflict(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;

    let response = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }],
            "idempotency_key": "sale-key-a"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    for body in [
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }]
        }),
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }],
            "idempotency_key": "sale-key-b"
        }),
    ] {
        let response = http_complete(&pool, &cookie, draft, body).await;
        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    }
    assert_eq!(sale_movement_count(&pool, draft).await, 1);
    assert_eq!(sale_journal_entry_count(&pool, draft).await, 1);
}

#[sqlx::test]
async fn reusing_sale_completion_key_on_another_draft_is_conflict_without_writes(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;

    let (first, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, first, product, dec!(1))
        .await
        .unwrap();
    let response = http_complete(
        &pool,
        &cookie,
        first,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }],
            "idempotency_key": "shared-sale-key"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let (second, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, second, product, dec!(1))
        .await
        .unwrap();
    let response = http_complete(
        &pool,
        &cookie,
        second,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }],
            "idempotency_key": "shared-sale-key"
        }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);

    assert_eq!(sale_status(&pool, second).await, "draft");
    assert_eq!(stored_sale_idempotency_key(&pool, second).await, None);
    assert_eq!(sale_movement_count(&pool, second).await, 0);
    assert_eq!(sale_journal_entry_count(&pool, second).await, 0);
    assert_eq!(current_stock(&pool, product).await, dec!(9));
}

#[sqlx::test]
async fn blank_and_overlong_sale_idempotency_keys_are_unprocessable(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;

    for key in ["".to_string(), "   ".to_string(), "k".repeat(101)] {
        let response = http_complete(
            &pool,
            &cookie,
            draft,
            serde_json::json!({
                "payments": [{ "payment_method_id": method, "amount": "100.00" }],
                "idempotency_key": key
            }),
        )
        .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(sale_status(&pool, draft).await, "draft");
    assert_eq!(stored_sale_idempotency_key(&pool, draft).await, None);
    assert_eq!(sale_movement_count(&pool, draft).await, 0);
    assert_eq!(sale_journal_entry_count(&pool, draft).await, 0);
    assert_eq!(current_stock(&pool, product).await, dec!(10));
}

#[sqlx::test]
async fn concurrent_keyed_sale_completions_commit_once_and_return_the_same_result(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;
    let body = serde_json::json!({
        "payments": [{ "payment_method_id": method, "amount": "100.00" }],
        "idempotency_key": "concurrent-sale-key"
    });

    let (first_response, second_response) = tokio::join!(
        http_complete(&pool, &cookie, draft, body.clone()),
        http_complete(&pool, &cookie, draft, body)
    );
    assert_eq!(first_response.status(), axum::http::StatusCode::OK);
    assert_eq!(second_response.status(), axum::http::StatusCode::OK);
    let first = completed_body(first_response).await;
    let second = completed_body(second_response).await;
    for field in [
        "sale_id",
        "doc_number",
        "total",
        "credit_applied",
        "movement_ids",
        "payment_movement_ids",
        "payment_id",
        "payment_doc_number",
        "completed_at",
    ] {
        assert_eq!(first[field], second[field], "concurrent replay {field}");
    }
    assert_eq!(sale_movement_count(&pool, draft).await, 1);
    assert_eq!(sale_journal_entry_count(&pool, draft).await, 1);
    assert_eq!(current_stock(&pool, product).await, dec!(9));
}

#[sqlx::test]
async fn http_cancel_physically_deletes_draft_and_rejects_completed_sale(pool: PgPool) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    let customer = seed_customer(&pool, "Customer Del").await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;
    let router = common::app(pool.clone());

    // 1. Open a draft with an item and cancel it -> 204 No Content.
    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(2))
        .await
        .unwrap();

    let res = router
        .clone()
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/cancel"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    // 2. Subsequent GET, PUT, complete, and cancel on the deleted draft all return 404.
    let res = router
        .clone()
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{draft}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let res = router
        .clone()
        .oneshot(
            with_session("PUT", &format!("/api/v1/sales/{draft}/customer"), &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "customer_id": customer }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let res = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "200.00" }]
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let res = router
        .clone()
        .oneshot(
            with_session("POST", &format!("/api/v1/sales/{draft}/cancel"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // 3. Cancelling a completed sale returns 409 Conflict.
    let (completed, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, completed, product, dec!(1))
        .await
        .unwrap();
    complete(&pool, completed, actor, dec!(100)).await.unwrap();

    let res = router
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{completed}/cancel"),
                &cookie,
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
}

#[sqlx::test]
async fn sale_doc_numbers_assign_on_completion_skip_drafts_and_preserve_on_replay(pool: PgPool) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;
    let router = common::app(pool.clone());

    // 1. Open draft has doc_number = null.
    let (first_draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, first_draft, product, dec!(1))
        .await
        .unwrap();
    let res = router
        .clone()
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{first_draft}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let draft_json = completed_body(res).await;
    assert!(
        draft_json["doc_number"].is_null(),
        "draft sale must report null doc_number: {draft_json}"
    );

    // 2. Completing the first sale assigns doc_number = 1 and exposes it on
    //    completion, detail, and list responses.
    let first_body = serde_json::json!({
        "payments": [{ "payment_method_id": method, "amount": "100.00" }],
        "idempotency_key": "sale-docnum-1"
    });
    let res = http_complete(&pool, &cookie, first_draft, first_body.clone()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let first_done = completed_body(res).await;
    assert_eq!(first_done["doc_number"].as_i64(), Some(1));

    // 3. Replaying with the same idempotency_key returns doc_number = 1 and
    //    does not advance sales_doc_number_seq.
    let res = http_complete(&pool, &cookie, first_draft, first_body).await;
    assert_eq!(res.status(), StatusCode::OK);
    let first_replay = completed_body(res).await;
    assert_eq!(first_replay["doc_number"].as_i64(), Some(1));

    let res = router
        .clone()
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{first_draft}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let first_detail = completed_body(res).await;
    assert_eq!(first_detail["doc_number"].as_i64(), Some(1));

    // 4. Opening and discarding a draft must not consume a sequence number.
    let (discarded_draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, discarded_draft, product, dec!(1))
        .await
        .unwrap();
    let res = router
        .clone()
        .oneshot(
            with_session(
                "POST",
                &format!("/api/v1/sales/{discarded_draft}/cancel"),
                &cookie,
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    // 5. Completing the next sale gets doc_number = 2 (contiguous after 1).
    let (second_draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, second_draft, product, dec!(1))
        .await
        .unwrap();
    let res = http_complete(
        &pool,
        &cookie,
        second_draft,
        serde_json::json!({
            "payments": [{ "payment_method_id": method, "amount": "100.00" }]
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let second_done = completed_body(res).await;
    assert_eq!(second_done["doc_number"].as_i64(), Some(2));

    // 6. GET /api/v1/sales returns both completed sales with their doc_numbers.
    let res = router
        .oneshot(
            with_session("GET", "/api/v1/sales", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let list_json = completed_body(res).await;
    let items = list_json["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(
        items[0]["id"].as_str(),
        Some(second_draft.to_string().as_str())
    );
    assert_eq!(items[0]["doc_number"].as_i64(), Some(2));
    assert_eq!(
        items[1]["id"].as_str(),
        Some(first_draft.to_string().as_str())
    );
    assert_eq!(items[1]["doc_number"].as_i64(), Some(1));
}

// --- Unified operational payments (S5) ----------------------------------

#[sqlx::test]
async fn sale_completion_writes_operational_payment_and_tenders_with_metadata(pool: PgPool) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let cash_method = cash(&pool).await;
    let card_wallet = payments::create_wallet(
        &pool,
        CreateWalletInput {
            name: "Bank".to_string(),
        },
    )
    .await
    .unwrap();
    let card_method = payments::create_method(
        &pool,
        CreateMethodInput {
            name: "Debit Card".to_string(),
            wallet_id: card_wallet,
        },
    )
    .await
    .unwrap();

    let cookie = login_cookie(&pool, &password).await;
    let router = common::app(pool.clone());

    // 1. Draft reports null payment_id, null payment_doc_number, empty payments.
    let (walkin_sale, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, walkin_sale, product, dec!(1))
        .await
        .unwrap();
    let draft_res = router
        .clone()
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{walkin_sale}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(draft_res.status(), StatusCode::OK);
    let draft_json = completed_body(draft_res).await;
    assert!(draft_json["payment_id"].is_null());
    assert!(draft_json["payment_doc_number"].is_null());
    assert_eq!(draft_json["payments"].as_array().unwrap().len(), 0);

    // 2. Complete walk-in multi-tender sale with trimmed reference/note and blank -> null.
    let res = http_complete(
        &pool,
        &cookie,
        walkin_sale,
        serde_json::json!({
            "payments": [
                {
                    "payment_method_id": cash_method,
                    "amount": "60.00",
                    "reference_number": "   ",
                    "note": "  exact cash  "
                },
                {
                    "payment_method_id": card_method,
                    "amount": "40.00",
                    "reference_number": "  BATCH-77  ",
                    "note": "   "
                }
            ],
            "idempotency_key": "s5-walkin-1"
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let done = completed_body(res).await;
    let payment_id: Uuid = done["payment_id"].as_str().unwrap().parse().unwrap();
    let payment_doc_number = done["payment_doc_number"].as_i64().unwrap();
    assert_eq!(payment_doc_number, 1);

    // Verify DB rows in payments and payment_tenders.
    let payment_row: (
        String,
        String,
        Decimal,
        Option<Uuid>,
        Option<Uuid>,
        Uuid,
        i64,
    ) = sqlx::query_as(
        "SELECT kind, direction, total, customer_id, sale_id, journal_entry_id, doc_number
             FROM payments WHERE id = $1",
    )
    .bind(payment_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(payment_row.0, "sale_payment");
    assert_eq!(payment_row.1, "inflow");
    assert_eq!(payment_row.2, dec!(100.00));
    assert_eq!(payment_row.3, None);
    assert_eq!(payment_row.4, Some(walkin_sale));
    assert_eq!(payment_row.6, 1);

    type TenderRow = (i16, Uuid, Decimal, Uuid, Option<String>, Option<String>);
    let tender_rows: Vec<TenderRow> = sqlx::query_as(
        "SELECT line_no, payment_method_id, amount, journal_line_id, reference_number, note
             FROM payment_tenders
             WHERE payment_id = $1
             ORDER BY line_no ASC",
    )
    .bind(payment_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(tender_rows.len(), 2);
    assert_eq!(tender_rows[0].0, 1);
    assert_eq!(tender_rows[0].1, cash_method);
    assert_eq!(tender_rows[0].2, dec!(60.00));
    assert_eq!(
        tender_rows[0].3.to_string(),
        done["payment_movement_ids"][0].as_str().unwrap()
    );
    assert_eq!(tender_rows[0].4, None);
    assert_eq!(tender_rows[0].5.as_deref(), Some("exact cash"));

    assert_eq!(tender_rows[1].0, 2);
    assert_eq!(tender_rows[1].1, card_method);
    assert_eq!(tender_rows[1].2, dec!(40.00));
    assert_eq!(
        tender_rows[1].3.to_string(),
        done["payment_movement_ids"][1].as_str().unwrap()
    );
    assert_eq!(tender_rows[1].4.as_deref(), Some("BATCH-77"));
    assert_eq!(tender_rows[1].5, None);

    // 3. Replaying with same idempotency_key returns identical payment_id and doc_number
    //    without writing a second row or advancing payments_doc_number_seq.
    let replay_res = http_complete(
        &pool,
        &cookie,
        walkin_sale,
        serde_json::json!({
            "payments": [
                { "payment_method_id": cash_method, "amount": "60.00" },
                { "payment_method_id": card_method, "amount": "40.00" }
            ],
            "idempotency_key": "s5-walkin-1"
        }),
    )
    .await;
    assert_eq!(replay_res.status(), StatusCode::OK);
    let replay = completed_body(replay_res).await;
    assert_eq!(replay["payment_id"], done["payment_id"]);
    assert_eq!(replay["payment_doc_number"], done["payment_doc_number"]);
    let payment_count: i64 = sqlx::query_scalar("SELECT count(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(payment_count, 1);

    // 4. GET /sales/{id} and GET /sales expose payment_id, payment_doc_number, and tender metadata.
    let detail_res = router
        .clone()
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{walkin_sale}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_res.status(), StatusCode::OK);
    let detail = completed_body(detail_res).await;
    assert_eq!(detail["payment_id"], done["payment_id"]);
    assert_eq!(detail["payment_doc_number"], 1);
    assert_eq!(detail["payments"][0]["amount"], "60.00");
    assert!(detail["payments"][0]["reference_number"].is_null());
    assert_eq!(detail["payments"][0]["note"], "exact cash");
    assert_eq!(detail["payments"][1]["amount"], "40.00");
    assert_eq!(detail["payments"][1]["reference_number"], "BATCH-77");
    assert!(detail["payments"][1]["note"].is_null());

    // 5. Registered customer split sale (upfront + on_account) records customer_id and upfront total only.
    let customer = seed_customer(&pool, "Split Buyer").await;
    let (split_sale, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::set_customer(&pool, split_sale, Some(customer))
        .await
        .unwrap();
    sales::add_item(&pool, split_sale, product, dec!(1))
        .await
        .unwrap();
    let split_res = http_complete(
        &pool,
        &cookie,
        split_sale,
        serde_json::json!({
            "payments": [{
                "payment_method_id": card_method,
                "amount": "35.00",
                "reference_number": "SPLIT-REF"
            }],
            "on_account": "65.00"
        }),
    )
    .await;
    assert_eq!(split_res.status(), StatusCode::OK);
    let split_done = completed_body(split_res).await;
    let split_payment_id: Uuid = split_done["payment_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(split_done["payment_doc_number"], 2);

    let split_payment_row: (Decimal, Option<Uuid>, Option<Uuid>) =
        sqlx::query_as("SELECT total, customer_id, sale_id FROM payments WHERE id = $1")
            .bind(split_payment_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(split_payment_row.0, dec!(35.00));
    assert_eq!(split_payment_row.1, Some(customer));
    assert_eq!(split_payment_row.2, Some(split_sale));

    // Verify GET /sales returns both sales with payment_id, payment_doc_number, and tender metadata.
    let list_res = router
        .oneshot(
            with_session("GET", "/api/v1/sales", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_res.status(), StatusCode::OK);
    let list = completed_body(list_res).await;
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["payment_id"], split_done["payment_id"]);
    assert_eq!(items[0]["payment_doc_number"], 2);
    assert_eq!(items[0]["on_account"], "65.00");
    assert_eq!(items[0]["payments"][0]["reference_number"], "SPLIT-REF");
    assert_eq!(items[1]["payment_id"], done["payment_id"]);
    assert_eq!(items[1]["payment_doc_number"], 1);
    assert_eq!(items[1]["payments"][1]["reference_number"], "BATCH-77");
}

#[sqlx::test]
async fn sale_without_tenders_skips_operational_payment_and_sequence(pool: PgPool) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let priced = seed_product(&pool, "Flour", dec!(100.00)).await;
    let free_sample = seed_product(&pool, "Sample", dec!(0.00)).await;
    stock(&pool, actor, priced, dec!(10)).await;
    stock(&pool, actor, free_sample, dec!(10)).await;
    let customer = seed_customer(&pool, "Account Buyer").await;
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;
    let router = common::app(pool.clone());

    // 1. First cash sale gets payment_doc_number = 1.
    let (cash_1, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, cash_1, priced, dec!(1))
        .await
        .unwrap();
    let done_1 = completed_body(
        http_complete(
            &pool,
            &cookie,
            cash_1,
            serde_json::json!({
                "payments": [{ "payment_method_id": method, "amount": "100.00" }]
            }),
        )
        .await,
    )
    .await;
    assert_eq!(done_1["payment_doc_number"], 1);

    // 2. 100% on-account sale writes NO payments row and returns null payment fields.
    let (credit_sale, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::set_customer(&pool, credit_sale, Some(customer))
        .await
        .unwrap();
    sales::add_item(&pool, credit_sale, priced, dec!(1))
        .await
        .unwrap();
    let credit_res = http_complete(
        &pool,
        &cookie,
        credit_sale,
        serde_json::json!({
            "payments": [],
            "on_account": "100.00",
            "idempotency_key": "s5-credit-only"
        }),
    )
    .await;
    assert_eq!(credit_res.status(), StatusCode::OK);
    let credit_done = completed_body(credit_res).await;
    assert!(credit_done["payment_id"].is_null());
    assert!(credit_done["payment_doc_number"].is_null());

    // Replaying 100% on-account sale keeps null payment fields.
    let credit_replay = completed_body(
        http_complete(
            &pool,
            &cookie,
            credit_sale,
            serde_json::json!({
                "payments": [],
                "on_account": "100.00",
                "idempotency_key": "s5-credit-only"
            }),
        )
        .await,
    )
    .await;
    assert!(credit_replay["payment_id"].is_null());
    assert!(credit_replay["payment_doc_number"].is_null());

    let detail = completed_body(
        router
            .clone()
            .oneshot(
                with_session("GET", &format!("/api/v1/sales/{credit_sale}"), &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(detail["payment_id"].is_null());
    assert!(detail["payment_doc_number"].is_null());
    assert_eq!(detail["payments"].as_array().unwrap().len(), 0);
    assert_eq!(detail["on_account"], "100.00");

    // 3. Zero-total sale writes NO payments row and returns null payment fields.
    let (zero_sale, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, zero_sale, free_sample, dec!(1))
        .await
        .unwrap();
    let zero_res = http_complete(
        &pool,
        &cookie,
        zero_sale,
        serde_json::json!({ "payments": [] }),
    )
    .await;
    assert_eq!(zero_res.status(), StatusCode::OK);
    let zero_done = completed_body(zero_res).await;
    assert!(zero_done["payment_id"].is_null());
    assert!(zero_done["payment_doc_number"].is_null());

    // 4. Next cash sale gets contiguous payment_doc_number = 2 (sequence unconsumed).
    let (cash_2, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, cash_2, priced, dec!(1))
        .await
        .unwrap();
    let done_2 = completed_body(
        http_complete(
            &pool,
            &cookie,
            cash_2,
            serde_json::json!({
                "payments": [{ "payment_method_id": method, "amount": "100.00" }]
            }),
        )
        .await,
    )
    .await;
    assert_eq!(done_2["payment_doc_number"], 2);

    let total_payments: i64 = sqlx::query_scalar("SELECT count(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(total_payments, 2);
}

#[sqlx::test]
async fn sale_completion_validates_tender_text_lengths_with_400(pool: PgPool) {
    use axum::http::StatusCode;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let product = seed_product(&pool, "Flour", dec!(100.00)).await;
    stock(&pool, actor, product, dec!(10)).await;
    let method = cash(&pool).await;
    let cookie = login_cookie(&pool, &password).await;

    let (draft, _) = sales::open_draft(&pool, actor).await.unwrap();
    sales::add_item(&pool, draft, product, dec!(1))
        .await
        .unwrap();

    // Oversized reference_number (>120 chars) -> 400 Bad Request, no side effects.
    let res = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{
                "payment_method_id": method,
                "amount": "100.00",
                "reference_number": "r".repeat(121)
            }]
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // Oversized note (>500 chars) -> 400 Bad Request, no side effects.
    let res = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{
                "payment_method_id": method,
                "amount": "100.00",
                "note": "n".repeat(501)
            }]
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    assert_eq!(sale_status(&pool, draft).await, "draft");
    assert_eq!(sale_movement_count(&pool, draft).await, 0);
    assert_eq!(sale_journal_entry_count(&pool, draft).await, 0);
    let payment_count: i64 = sqlx::query_scalar("SELECT count(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(payment_count, 0);

    // Exact max lengths (120 / 500) succeed.
    let max_ref = "r".repeat(120);
    let max_note = "n".repeat(500);
    let res = http_complete(
        &pool,
        &cookie,
        draft,
        serde_json::json!({
            "payments": [{
                "payment_method_id": method,
                "amount": "100.00",
                "reference_number": max_ref,
                "note": max_note
            }]
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[sqlx::test]
async fn sale_reads_preserve_tenders_and_on_account_for_baseline_sales_without_payment_rows(
    pool: PgPool,
) {
    use axum::body::Body;
    use axum::http::StatusCode;
    use organox::ledger::{
        self, JournalEntrySource, JournalEntryType, JournalLineKind, NewJournalEntry,
        NewJournalLine, SALES_REVENUE_ACCOUNT_ID,
    };
    use tower::ServiceExt;

    let (actor, password) = seed_user_with_password(&pool, "cashier", Role::Owner).await;
    let cookie = login_cookie(&pool, &password).await;
    let method = cash(&pool).await;
    let wallet_account: Uuid = sqlx::query_scalar(
        "SELECT w.ledger_account_id
         FROM payment_methods pm
         JOIN wallets w ON w.id = pm.wallet_id
         WHERE pm.id = $1",
    )
    .bind(method)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Simulate a baseline completed sale that has a sale_completion ledger entry
    // with a cash_leg tender but NO operational `payments` / `payment_tenders` rows.
    let sale_id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO sales (id, status, doc_number, total, created_by, completed_by, completed_at)
         VALUES ($1, 'completed', nextval('public.sales_doc_number_seq'), 150.00, $2, $2, now())",
    )
    .bind(sale_id)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();

    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::SaleCompletion,
            source: JournalEntrySource::Sale(sale_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![
                NewJournalLine::debit(wallet_account, JournalLineKind::CashLeg, dec!(150.00))
                    .with_payment_method(Some(method)),
                NewJournalLine::credit(
                    SALES_REVENUE_ACCOUNT_ID,
                    JournalLineKind::RevenueLeg,
                    dec!(150.00),
                ),
            ],
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let router = app(pool.clone());

    // Detail read preserves the ledger tender and reports on_account = 0.00.
    let detail_res = router
        .clone()
        .oneshot(
            with_session("GET", &format!("/api/v1/sales/{sale_id}"), &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_res.status(), StatusCode::OK);
    let detail = completed_body(detail_res).await;
    assert!(detail["payment_id"].is_null());
    assert!(detail["payment_doc_number"].is_null());
    assert_eq!(detail["on_account"], "0.00");
    let tenders = detail["payments"].as_array().unwrap();
    assert_eq!(tenders.len(), 1);
    assert_eq!(tenders[0]["payment_method_id"], method.to_string());
    assert_eq!(tenders[0]["amount"], "150.00");
    assert!(tenders[0]["reference_number"].is_null());
    assert!(tenders[0]["note"].is_null());

    // List read preserves the same tender and on_account = 0.00.
    let list_res = router
        .oneshot(
            with_session("GET", "/api/v1/sales", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_res.status(), StatusCode::OK);
    let list_json = completed_body(list_res).await;
    let entry = list_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == sale_id.to_string())
        .expect("baseline sale in list");
    assert_eq!(entry["on_account"], "0.00");
    assert_eq!(entry["payments"].as_array().unwrap().len(), 1);
    assert_eq!(entry["payments"][0]["amount"], "150.00");
}
