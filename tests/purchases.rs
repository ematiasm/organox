//! Purchases integration tests.
//!
//! Protects the full draft-to-confirm cash purchase lifecycle:
//!  * one open draft per operator;
//!  * goods only (services and inactive products rejected);
//!  * active supplier required on attach and on completion, name frozen at close;
//!  * transactional completion writes `stock_movements` (`purchase` + `unit_cost`)
//!    and `wallet_movements` (`purchase_payment`, subtracting from wallet balance);
//!  * split payments must equal server total; zero-total purchases accept empty payments;
//!  * completed purchases are immutable (`409`); discarded drafts are physically deleted (`404`);
//!  * paginated list with status/supplier filters and RFC 7807 HTTP contract.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, seed_actor, test_password};
use organox::auth::model::Role;
use organox::auth::repository::{self as auth_repo, NewUser};
use organox::auth::{password, validation};
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{self as catalog, CreateProductInput, UpdateProductInput};
use organox::payments::model::WalletMovementKind;
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use organox::purchases::model::{PurchasePaymentInput, PurchaseStatus};
use organox::purchases::service::{self as purchases, PurchaseError};
use organox::supplier_accounts::model::SupplierAccountEntryKind;
use organox::supplier_accounts::repository::{self as supplier_accounts, NewSupplierPayment};
use organox::suppliers::service::{self as suppliers, CreateSupplierInput, UpdateSupplierInput};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn seed_user(pool: &PgPool, username: &str, role: Role) -> (Uuid, String) {
    let password = test_password();
    let username = validation::ValidatedUsername::parse(username).expect("username");
    let display_name =
        validation::ValidatedDisplayName::parse(username.as_str()).expect("display_name");
    let hash = password::hash(&password).expect("hash");
    let id = auth_repo::create_user(
        pool,
        NewUser {
            username: &username,
            display_name: &display_name,
            email: None,
            password_hash: &hash,
            role,
        },
    )
    .await
    .expect("user");
    (id, password)
}

async fn login_cookie(app: &axum::Router, username: &str, password: &str) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "username": username, "password": password }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response
        .headers()
        .get("set-cookie")
        .expect("session cookie")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).expect("valid json")
}

async fn seed_good(pool: &PgPool, name: &str) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: None,
            price: Some(dec!(500.00)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("product")
}

/// Point a seeded product at the fractional `g` unit (migration 0016):
/// fixtures that record fractional quantities are measured goods.
async fn assign_gram_unit(pool: &PgPool, product: Uuid) {
    let g: Uuid = "22222222-2222-4222-8222-222222222222".parse().unwrap();
    sqlx::query("UPDATE products SET unit_id = $1 WHERE id = $2")
        .bind(g)
        .bind(product)
        .execute(pool)
        .await
        .unwrap();
}

async fn seed_service_product(pool: &PgPool, name: &str) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Service,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: None,
            price: Some(dec!(500.00)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("service")
}

async fn seed_supplier(pool: &PgPool, name: &str) -> Uuid {
    seed_supplier_with_limit(pool, name, None).await
}

async fn seed_supplier_with_limit(
    pool: &PgPool,
    name: &str,
    credit_limit: Option<Decimal>,
) -> Uuid {
    suppliers::create_supplier(
        pool,
        CreateSupplierInput {
            name: name.to_string(),
            tax_id: None,
            email: None,
            phone: None,
            credit_limit,
            payment_term_days: None,
        },
    )
    .await
    .expect("supplier")
}

async fn seed_wallet_and_method(
    pool: &PgPool,
    wallet_name: &str,
    method_name: &str,
) -> (Uuid, Uuid) {
    let wallet_id = payments::create_wallet(
        pool,
        CreateWalletInput {
            name: wallet_name.to_string(),
        },
    )
    .await
    .expect("wallet");
    let method_id = payments::create_method(
        pool,
        CreateMethodInput {
            name: method_name.to_string(),
            wallet_id,
        },
    )
    .await
    .expect("method");
    (wallet_id, method_id)
}

// --- Draft lifecycle and item rules -------------------------------------

#[sqlx::test]
async fn open_draft_reuses_the_operators_open_draft(pool: PgPool) {
    let (user_a, _) = seed_user(&pool, "user_a", Role::Manager).await;
    let (user_b, _) = seed_user(&pool, "user_b", Role::Manager).await;

    let (id1, reused1) = purchases::open_draft(&pool, user_a).await.unwrap();
    assert!(!reused1);

    let (id2, reused2) = purchases::open_draft(&pool, user_a).await.unwrap();
    assert_eq!(id1, id2);
    assert!(reused2);

    // Another operator gets their own draft.
    let (id_b, reused_b) = purchases::open_draft(&pool, user_b).await.unwrap();
    assert_ne!(id1, id_b);
    assert!(!reused_b);
}

#[sqlx::test]
async fn concurrent_open_draft_creates_only_one_draft_per_operator(pool: PgPool) {
    let (actor, _) = seed_user(&pool, "race", Role::Manager).await;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(8));

    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let pool = pool.clone();
        let barrier = std::sync::Arc::clone(&barrier);
        set.spawn(async move {
            barrier.wait().await;
            purchases::open_draft(&pool, actor).await
        });
    }

    let mut results = Vec::new();
    while let Some(joined) = set.join_next().await {
        results.push(
            joined
                .expect("task must not panic")
                .expect("open_draft must succeed under concurrency"),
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

    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM purchases WHERE created_by = $1 AND status = 'draft'",
    )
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
        sqlx::query("INSERT INTO purchases (id, status, created_by) VALUES ($1, 'draft', $2)")
            .bind(Uuid::now_v7())
            .bind(actor)
            .execute(&pool)
            .await
            .expect_err("partial unique index must reject a second open draft for the same user");
    let db_err = dup_err.as_database_error().expect("database error");
    assert_eq!(db_err.code().as_deref(), Some("23505"));
    assert_eq!(
        db_err.constraint(),
        Some("purchases_one_open_draft_per_user_idx")
    );
}

#[sqlx::test]
async fn set_supplier_serializes_with_concurrent_deactivation(pool: PgPool) {
    let (actor, _) = seed_user(&pool, "race-sup", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Vendor Race").await;
    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE suppliers SET is_active = false WHERE id = $1")
        .bind(supplier_id)
        .execute(&mut *tx)
        .await
        .unwrap();

    let pool_clone = pool.clone();
    let handle = tokio::spawn(async move {
        purchases::set_supplier(&pool_clone, draft_id, Some(supplier_id)).await
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    tx.commit().await.unwrap();

    let err = handle
        .await
        .expect("task must not panic")
        .expect_err("must reject supplier deactivated concurrently");
    assert!(
        matches!(err, PurchaseError::SupplierInactive),
        "expected SupplierInactive, got {err:?}"
    );
    let stored: Option<Uuid> =
        sqlx::query_scalar("SELECT supplier_id FROM purchases WHERE id = $1")
            .bind(draft_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, None);
}

#[sqlx::test]
async fn rejects_services_inactive_products_and_invalid_quantities_or_costs(pool: PgPool) {
    let (actor, _) = seed_user(&pool, "actor", Role::Manager).await;
    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    let svc = seed_service_product(&pool, "Delivery").await;
    let good = seed_good(&pool, "Flour").await;

    let err = purchases::add_item(&pool, draft_id, svc, dec!(1), dec!(100.00))
        .await
        .unwrap_err();
    assert!(matches!(err, PurchaseError::ServiceNotPurchasable));

    let err = purchases::add_item(&pool, draft_id, good, dec!(0), dec!(100.00))
        .await
        .unwrap_err();
    assert!(matches!(err, PurchaseError::QuantityNotPositive));

    let err = purchases::add_item(&pool, draft_id, good, dec!(1.1234), dec!(100.00))
        .await
        .unwrap_err();
    assert!(matches!(err, PurchaseError::QuantityPrecision));

    let err = purchases::add_item(&pool, draft_id, good, dec!(1), dec!(-1.00))
        .await
        .unwrap_err();
    assert!(matches!(err, PurchaseError::UnitCostNegative));

    let err = purchases::add_item(&pool, draft_id, good, dec!(1), dec!(10.005))
        .await
        .unwrap_err();
    assert!(matches!(err, PurchaseError::UnitCostPrecision));

    // Deactivated product cannot be added.
    catalog::deactivate_product(&pool, good).await.unwrap();
    let err = purchases::add_item(&pool, draft_id, good, dec!(2), dec!(50.00))
        .await
        .unwrap_err();
    assert!(matches!(err, PurchaseError::ProductInactive));
}

#[sqlx::test]
async fn add_update_and_remove_items_recalculate_total(pool: PgPool) {
    let (actor, _) = seed_user(&pool, "actor", Role::Manager).await;
    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    let flour = seed_good(&pool, "Flour").await;
    let sugar = seed_good(&pool, "Sugar").await;
    assign_gram_unit(&pool, sugar).await;

    let p = purchases::add_item(&pool, draft_id, flour, dec!(2), dec!(150.00))
        .await
        .unwrap();
    assert_eq!(p.total(), dec!(300.00));

    // Adding same product sums quantity and updates unit_cost.
    let p = purchases::add_item(&pool, draft_id, flour, dec!(3), dec!(160.00))
        .await
        .unwrap();
    assert_eq!(p.items.len(), 1);
    assert_eq!(p.items[0].quantity, dec!(5));
    assert_eq!(p.items[0].unit_cost, dec!(160.00));
    assert_eq!(p.total(), dec!(800.00));

    // Adding a second product and updating via set_item.
    let p = purchases::add_item(&pool, draft_id, sugar, dec!(1.5), dec!(200.00))
        .await
        .unwrap();
    assert_eq!(p.total(), dec!(1100.00));

    let p = purchases::set_item(&pool, draft_id, sugar, dec!(2), dec!(210.00))
        .await
        .unwrap();
    assert_eq!(p.total(), dec!(1220.00));

    let p = purchases::remove_item(&pool, draft_id, flour)
        .await
        .unwrap();
    assert_eq!(p.items.len(), 1);
    assert_eq!(p.total(), dec!(420.00));
}

// --- Supplier attachment and completion ---------------------------------

/// A note is bounded at storage, not at the operator: a 600-character note is
/// truncated to the documented 500 rather than refusing the purchase that
/// already happened.
#[sqlx::test]
async fn a_long_note_is_truncated_to_the_documented_bound(pool: PgPool) {
    let (actor, _) = seed_user(&pool, "actor", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Molino Norte").await;
    let flour = seed_good(&pool, "Flour").await;
    let (_, cash_method) = seed_wallet_and_method(&pool, "Cash Box", "Cash").await;

    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, draft_id, Some(supplier_id))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, flour, dec!(1), dec!(10.00))
        .await
        .unwrap();

    let long_note = "x".repeat(600);
    purchases::complete(
        &pool,
        draft_id,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: cash_method,
            amount: dec!(10.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        Some(&long_note),
    )
    .await
    .unwrap();

    let closed = purchases::get_purchase(&pool, draft_id).await.unwrap();
    assert_eq!(
        closed.note.as_deref().unwrap_or_default(),
        "x".repeat(500),
        "the note keeps exactly its first 500 characters, not a filler of the right length"
    );
}

#[sqlx::test]
async fn completes_a_purchase_atomically_adding_stock_and_deducting_wallets(pool: PgPool) {
    let (actor, _) = seed_user(&pool, "actor", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Molino Norte").await;
    let flour = seed_good(&pool, "Flour").await;
    let (cash_wallet, cash_method) = seed_wallet_and_method(&pool, "Cash Box", "Cash").await;
    let (bank_wallet, bank_method) = seed_wallet_and_method(&pool, "Bank", "Transfer").await;

    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, draft_id, Some(supplier_id))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, flour, dec!(10), dec!(125.50))
        .await
        .unwrap();

    // Split cash + bank payment summing exactly to 1255.00.
    let completed = purchases::complete(
        &pool,
        draft_id,
        actor,
        &[
            PurchasePaymentInput {
                payment_method_id: cash_method,
                amount: dec!(500.00),
                reference_number: None,
                note: None,
            },
            PurchasePaymentInput {
                payment_method_id: bank_method,
                amount: dec!(755.00),
                reference_number: None,
                note: None,
            },
        ],
        Decimal::ZERO,
        Some("Invoice #42"),
    )
    .await
    .unwrap();

    assert_eq!(completed.purchase_id, draft_id);
    assert_eq!(completed.total, dec!(1255.00));
    assert_eq!(completed.movement_ids.len(), 1);
    assert_eq!(completed.payment_movement_ids.len(), 2);
    assert_eq!(completed.credit_applied, dec!(0.00));

    // Stock increased by 10 with reason=purchase and unit_cost=125.50.
    let product = catalog::get_product(&pool, flour).await.unwrap();
    assert_eq!(product.stock, Some(dec!(10)));
    let stock_moves = catalog::list_movements(&pool, flour, 10).await.unwrap();
    assert_eq!(stock_moves.len(), 1);
    assert_eq!(stock_moves[0].reason, MovementReason::Purchase);
    assert_eq!(stock_moves[0].quantity, dec!(10));
    assert_eq!(stock_moves[0].unit_cost, Some(dec!(125.50)));
    let source: (Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT sale_id, purchase_id, credit_note_id, purchase_return_id \
         FROM stock_movements WHERE reason = 'purchase'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(source, (None, Some(draft_id), None, None));

    // Wallets deducted with purchase_payment linked to this purchase.
    let cash = payments::get_wallet(&pool, cash_wallet).await.unwrap();
    let bank = payments::get_wallet(&pool, bank_wallet).await.unwrap();
    assert_eq!(cash.balance, dec!(-500.00));
    assert_eq!(bank.balance, dec!(-755.00));

    let cash_moves = payments::list_movements(&pool, cash_wallet, 10, None)
        .await
        .unwrap();
    assert_eq!(cash_moves.len(), 1);
    assert_eq!(cash_moves[0].kind, WalletMovementKind::PurchasePayment);
    assert_eq!(cash_moves[0].purchase_id, Some(draft_id));
    assert_eq!(cash_moves[0].payment_method_id, Some(cash_method));

    // Renaming the supplier afterwards does NOT change the frozen snapshot.
    suppliers::update_supplier(
        &pool,
        supplier_id,
        UpdateSupplierInput {
            name: Some("Molino Norte Renamed".to_string()),
            tax_id: None,
            email: None,
            phone: None,
            is_active: None,
            credit_limit: None,

            payment_term_days: None,
        },
    )
    .await
    .unwrap();

    let closed = purchases::get_purchase(&pool, draft_id).await.unwrap();
    assert_eq!(closed.status, PurchaseStatus::Completed);
    assert_eq!(closed.supplier_name.as_deref(), Some("Molino Norte"));
    assert_eq!(closed.note.as_deref(), Some("Invoice #42"));

    // Completed purchase is immutable.
    assert!(matches!(
        purchases::add_item(&pool, draft_id, flour, dec!(1), dec!(10.00))
            .await
            .unwrap_err(),
        PurchaseError::NotEditable
    ));
    assert!(matches!(
        purchases::set_supplier(&pool, draft_id, None)
            .await
            .unwrap_err(),
        PurchaseError::NotEditable
    ));
    assert!(matches!(
        purchases::cancel(&pool, draft_id).await.unwrap_err(),
        PurchaseError::NotEditable
    ));
}

#[sqlx::test]
async fn completion_guards_supplier_items_and_payment_sum_without_partial_writes(pool: PgPool) {
    let (actor, _) = seed_user(&pool, "actor", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Vendor A").await;
    let flour = seed_good(&pool, "Flour").await;
    let (wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();

    // Missing supplier rejected.
    purchases::add_item(&pool, draft_id, flour, dec!(2), dec!(100.00))
        .await
        .unwrap();
    let err = purchases::complete(
        &pool,
        draft_id,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(200.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, PurchaseError::SupplierRequired));

    // Attach supplier, then test payment mismatch leaves zero stock & wallet writes.
    purchases::set_supplier(&pool, draft_id, Some(supplier_id))
        .await
        .unwrap();
    let err = purchases::complete(
        &pool,
        draft_id,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(150.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, PurchaseError::PaymentMismatch { .. }));
    assert_eq!(
        catalog::get_product(&pool, flour).await.unwrap().stock,
        Some(dec!(0))
    );
    assert_eq!(
        payments::get_wallet(&pool, wallet_id)
            .await
            .unwrap()
            .balance,
        dec!(0)
    );

    // Deactivating the supplier before completion blocks completion.
    suppliers::deactivate_supplier(&pool, supplier_id)
        .await
        .unwrap();
    let err = purchases::complete(
        &pool,
        draft_id,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(200.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, PurchaseError::SupplierInactive));

    // Cannot attach an inactive supplier to a draft either.
    let (draft2, _) = purchases::open_draft(&pool, actor).await.unwrap();
    assert_eq!(draft2, draft_id);
    let err = purchases::set_supplier(&pool, draft_id, Some(supplier_id))
        .await
        .unwrap_err();
    assert!(matches!(err, PurchaseError::SupplierInactive));
}

#[sqlx::test]
async fn zero_total_purchase_completes_with_empty_payments_and_cancel_closes_draft(pool: PgPool) {
    let (actor, _) = seed_user(&pool, "actor", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Sample Vendor").await;
    let flour = seed_good(&pool, "Sample Flour").await;

    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, draft_id, Some(supplier_id))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, flour, dec!(3), dec!(0.00))
        .await
        .unwrap();

    let completed = purchases::complete(&pool, draft_id, actor, &[], Decimal::ZERO, None)
        .await
        .unwrap();
    assert_eq!(completed.total, dec!(0.00));
    assert!(completed.payment_movement_ids.is_empty());
    assert_eq!(
        catalog::get_product(&pool, flour).await.unwrap().stock,
        Some(dec!(3))
    );

    // Next draft can be discarded (physically deleted along with its items) and leaves no stock trace.
    let (draft2, reused) = purchases::open_draft(&pool, actor).await.unwrap();
    assert!(!reused);
    purchases::add_item(&pool, draft2, flour, dec!(2), dec!(10.00))
        .await
        .unwrap();
    purchases::cancel(&pool, draft2).await.unwrap();
    assert!(matches!(
        purchases::get_purchase(&pool, draft2).await,
        Err(PurchaseError::NotFound)
    ));
    let draft2_items: i64 =
        sqlx::query_scalar("SELECT count(*) FROM purchase_items WHERE purchase_id = $1")
            .bind(draft2)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(draft2_items, 0);
}

// --- HTTP contract & paginated list -------------------------------------

#[sqlx::test]
async fn http_purchase_flow_and_paginated_list(pool: PgPool) {
    let (_, password) = seed_user(&pool, "mgr", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Distro Central").await;
    let flour = seed_good(&pool, "Flour").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool);

    // Unauthenticated -> 401
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/purchases")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let cookie = login_cookie(&router, "mgr", &password).await;

    // POST /purchases/draft -> 201 { id, reused: false }
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/purchases/draft")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let draft = json_body(res).await;
    let purchase_id = draft["id"].as_str().unwrap().to_string();
    assert_eq!(draft["reused"], false);

    // Second POST /purchases/draft -> 200 { id, reused: true }
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/purchases/draft")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let draft2 = json_body(res).await;
    assert_eq!(draft2["id"], purchase_id);
    assert_eq!(draft2["reused"], true);

    // PUT /purchases/{id}/supplier -> 204
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{purchase_id}/supplier"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "supplier_id": supplier_id }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    // POST /purchases/{id}/items -> 200 PurchaseResponse
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{purchase_id}/items"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "product_id": flour,
                        "quantity": "4",
                        "unit_cost": "250.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["total"], "1000.00");
    assert_eq!(body["supplier_name"], "Distro Central");

    // POST /purchases/{id}/complete -> 200
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{purchase_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [
                            { "payment_method_id": method_id, "amount": "1000.00" }
                        ],
                        "note": "Delivery morning"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let done = json_body(res).await;
    assert_eq!(done["total"], "1000.00");
    assert_eq!(done["credit_applied"], "0.00");

    // GET /purchases?status=completed -> 200 paginated
    let res = router
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/purchases?status=completed&supplier_id={supplier_id}"
                ))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let list = json_body(res).await;
    assert_eq!(list["total"], 1);
    assert_eq!(list["items"][0]["id"], purchase_id);
    assert_eq!(list["items"][0]["total"], "1000.00");
    assert_eq!(list["items"][0]["supplier_name"], "Distro Central");
    // The ledger names the operator who completed the purchase via ActorRef
    // (no email or username PII).
    assert_eq!(list["items"][0]["operator"]["display_name"], "mgr");
    assert!(list["items"][0]["operator"]["id"].as_str().is_some());
    assert!(list["items"][0].get("operator_email").is_none());
    assert!(list["items"][0]["operator"].get("email").is_none());
    assert!(list["items"][0]["operator"].get("username").is_none());
}

#[sqlx::test]
async fn inactive_product_returns_409_on_add_and_complete_and_omitted_supplier_returns_422(
    pool: PgPool,
) {
    let (_, password) = seed_user(&pool, "probe-http", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Vendor Probe").await;
    let good1 = seed_good(&pool, "Oats").await;
    let good2 = seed_good(&pool, "Barley").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "probe-http", &password).await;

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/purchases/draft")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let pid = json_body(res).await["id"].as_str().unwrap().to_string();

    // S10: adding an inactive product returns 409 Conflict (not 404).
    catalog::deactivate_product(&pool, good1).await.unwrap();
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{pid}/items"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": good1, "quantity": "2", "unit_cost": "10.00" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(
        res.headers().get("content-type").unwrap(),
        "application/problem+json"
    );

    // Attach supplier, then verify omitted `supplier_id` (`{}`) returns 422 and keeps supplier.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{pid}/supplier"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "supplier_id": supplier_id }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{pid}/supplier"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(json!({}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/purchases/{pid}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(json_body(res).await["supplier_id"], supplier_id.to_string());

    // S10: completing after deactivating a draft's product returns 409 with zero ledger writes.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{pid}/items"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": good2, "quantity": "2", "unit_cost": "10.00" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    catalog::deactivate_product(&pool, good2).await.unwrap();
    let res = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{pid}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "payments": [{ "payment_method_id": method_id, "amount": "20.00" }] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(
        catalog::get_product(&pool, good2).await.unwrap().stock,
        Some(dec!(0))
    );
}

// --- On-account completion, credit limits, and auto-credit application ---

async fn prepare_http_draft(
    pool: &PgPool,
    actor: Uuid,
    supplier_id: Uuid,
    product_id: Uuid,
    quantity: Decimal,
    unit_cost: Decimal,
) -> Uuid {
    let (draft_id, _) = purchases::open_draft(pool, actor).await.unwrap();
    purchases::set_supplier(pool, draft_id, Some(supplier_id))
        .await
        .unwrap();
    purchases::add_item(pool, draft_id, product_id, quantity, unit_cost)
        .await
        .unwrap();
    draft_id
}

async fn prepay_supplier(
    pool: &PgPool,
    wallet_id: Uuid,
    method_id: Uuid,
    supplier_id: Uuid,
    amount: Decimal,
    actor: Uuid,
) -> Uuid {
    let mut tx = pool.begin().await.unwrap();
    let wallet_account_id: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM wallets WHERE id = $1")
            .bind(wallet_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    let lock = supplier_accounts::lock_supplier(&mut tx, supplier_id)
        .await
        .unwrap();
    let rec = supplier_accounts::record_payment(
        &mut tx,
        &lock,
        NewSupplierPayment {
            wallet_id,
            wallet_account_id,
            payment_method_id: method_id,
            amount,
            allocations: &[],
            idempotency_key: None,
            idempotency_hash: None,
            reference_number: None,
            note: Some("supplier advance"),
            created_by: actor,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    rec.entry_id
}

#[sqlx::test]
async fn pure_on_account_purchase_records_stock_and_payable_without_wallet_movement(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "acct-pure", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Credit Mill").await;
    let flour = seed_good(&pool, "Flour").await;
    let (wallet_id, _method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let draft_id =
        prepare_http_draft(&pool, actor, supplier_id, flour, dec!(4), dec!(100.00)).await;

    let router = app(pool.clone());
    let cookie = login_cookie(&router, "acct-pure", &password).await;

    let res = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [],
                        "on_account": "400.00",
                        "note": "Net 30"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let done = json_body(res).await;
    assert_eq!(done["purchase_id"], draft_id.to_string());
    assert_eq!(done["total"], "400.00");
    assert_eq!(done["movement_ids"].as_array().unwrap().len(), 1);
    assert!(done["payment_movement_ids"].as_array().unwrap().is_empty());
    assert_eq!(done["credit_applied"], "0.00");

    // Stock inflow written.
    let product = catalog::get_product(&pool, flour).await.unwrap();
    assert_eq!(product.stock, Some(dec!(4)));
    let stock_moves = catalog::list_movements(&pool, flour, 10).await.unwrap();
    assert_eq!(stock_moves.len(), 1);
    assert_eq!(stock_moves[0].reason, MovementReason::Purchase);
    assert_eq!(stock_moves[0].unit_cost, Some(dec!(100.00)));

    // Zero wallet movements.
    assert_eq!(
        payments::get_wallet(&pool, wallet_id)
            .await
            .unwrap()
            .balance,
        dec!(0.00)
    );
    assert!(
        payments::list_movements(&pool, wallet_id, 10, None)
            .await
            .unwrap()
            .is_empty()
    );

    // purchase_charge in supplier_account_entries and derived supplier balance == total.
    let mut conn = pool.acquire().await.unwrap();
    let (entries, _entries_total) = supplier_accounts::list_entries_in(
        &mut conn,
        supplier_id,
        organox::supplier_accounts::model::StatementOrder::OldestFirst,
        100,
        0,
    )
    .await
    .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0.kind, SupplierAccountEntryKind::PurchaseCharge);
    assert_eq!(entries[0].0.amount, dec!(400.00));
    assert_eq!(entries[0].0.purchase_id, Some(draft_id));

    let supplier = suppliers::get_supplier(&pool, supplier_id).await.unwrap();
    assert_eq!(supplier.balance, dec!(400.00));
    assert_eq!(supplier.available_credit, dec!(0.00));
}

#[sqlx::test]
async fn mixed_cash_and_on_account_purchase_writes_wallet_outflow_and_payable(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "acct-mixed", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Split Vendor").await;
    let sugar = seed_good(&pool, "Sugar").await;
    let (wallet_id, method_id) = seed_wallet_and_method(&pool, "Bank", "Transfer").await;

    let draft_id =
        prepare_http_draft(&pool, actor, supplier_id, sugar, dec!(10), dec!(100.00)).await;

    let router = app(pool.clone());
    let cookie = login_cookie(&router, "acct-mixed", &password).await;

    let res = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [
                            { "payment_method_id": method_id, "amount": "350.00" }
                        ],
                        "on_account": "650.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let done = json_body(res).await;
    assert_eq!(done["total"], "1000.00");
    assert_eq!(done["payment_movement_ids"].as_array().unwrap().len(), 1);
    assert_eq!(done["credit_applied"], "0.00");

    // Stock inflow recorded.
    assert_eq!(
        catalog::get_product(&pool, sugar).await.unwrap().stock,
        Some(dec!(10))
    );

    // Wallet outflow for the cash portion only.
    let wallet = payments::get_wallet(&pool, wallet_id).await.unwrap();
    assert_eq!(wallet.balance, dec!(-350.00));
    let moves = payments::list_movements(&pool, wallet_id, 10, None)
        .await
        .unwrap();
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].kind, WalletMovementKind::PurchasePayment);
    assert_eq!(moves[0].amount, dec!(350.00));
    assert_eq!(moves[0].purchase_id, Some(draft_id));

    // Option A: every supplier purchase posts the full purchase_charge plus its immediate payment.
    let mut conn = pool.acquire().await.unwrap();
    let (entries, _entries_total) = supplier_accounts::list_entries_in(
        &mut conn,
        supplier_id,
        organox::supplier_accounts::model::StatementOrder::OldestFirst,
        100,
        0,
    )
    .await
    .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].0.kind, SupplierAccountEntryKind::PurchaseCharge);
    assert_eq!(entries[0].0.amount, dec!(1000.00));
    assert_eq!(entries[0].0.purchase_id, Some(draft_id));
    assert_eq!(entries[1].0.kind, SupplierAccountEntryKind::Payment);
    assert_eq!(entries[1].0.amount, dec!(-350.00));
    assert_eq!(entries[1].0.purchase_id, Some(draft_id));

    let supplier = suppliers::get_supplier(&pool, supplier_id).await.unwrap();
    assert_eq!(supplier.balance, dec!(650.00));
    assert_eq!(supplier.available_credit, dec!(0.00));
}

#[sqlx::test]
async fn on_account_purchase_allows_exceeding_informational_credit_limit(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "acct-cap", Role::Manager).await;
    let zero_cap_supplier =
        seed_supplier_with_limit(&pool, "Zero Cap Mill", Some(dec!(0.00))).await;
    let capped_supplier = seed_supplier_with_limit(&pool, "Capped Mill", Some(dec!(500.00))).await;
    let oats = seed_good(&pool, "Oats").await;
    let wheat = seed_good(&pool, "Wheat").await;
    assign_gram_unit(&pool, wheat).await;
    let (wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let router = app(pool.clone());
    let cookie = login_cookie(&router, "acct-cap", &password).await;

    // 1. Supplier with credit_limit == 0.00: on_account > 0 succeeds (informational cap).
    let draft_zero =
        prepare_http_draft(&pool, actor, zero_cap_supplier, oats, dec!(1), dec!(100.00)).await;
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_zero}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "payments": [], "on_account": "100.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        catalog::get_product(&pool, oats).await.unwrap().stock,
        Some(dec!(1))
    );
    assert_eq!(
        suppliers::get_supplier(&pool, zero_cap_supplier)
            .await
            .unwrap()
            .balance,
        dec!(100.00)
    );

    // 2. Capped supplier (credit_limit == 500.00): 300.00 + 200.01 (500.01 > 500.00) succeeds.
    let p1 = prepare_http_draft(&pool, actor, capped_supplier, wheat, dec!(3), dec!(100.00)).await;
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{p1}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "payments": [], "on_account": "300.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let p2 = prepare_http_draft(
        &pool,
        actor,
        capped_supplier,
        wheat,
        dec!(2.5),
        dec!(100.00),
    )
    .await;
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{p2}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "49.99" }],
                        "on_account": "200.01"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        suppliers::get_supplier(&pool, capped_supplier)
            .await
            .unwrap()
            .balance,
        dec!(500.01)
    );
    assert_eq!(
        payments::get_wallet(&pool, wallet_id)
            .await
            .unwrap()
            .balance,
        dec!(-49.99)
    );
    assert_eq!(
        catalog::get_product(&pool, wheat).await.unwrap().stock,
        Some(dec!(5.5))
    );
    assert_eq!(
        purchases::get_purchase(&pool, p2).await.unwrap().status,
        PurchaseStatus::Completed
    );
}

#[sqlx::test]
async fn on_account_validation_rejects_negative_precision_and_sum_mismatch(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "acct-val", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Validation Mill").await;
    let corn = seed_good(&pool, "Corn").await;
    let (wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let draft_id = prepare_http_draft(&pool, actor, supplier_id, corn, dec!(2), dec!(100.00)).await;

    let router = app(pool.clone());
    let cookie = login_cookie(&router, "acct-val", &password).await;

    let invalid_payloads = [
        // Negative on_account.
        json!({
            "payments": [{ "payment_method_id": method_id, "amount": "210.00" }],
            "on_account": "-10.00"
        }),
        // More than 2 decimal places.
        json!({
            "payments": [],
            "on_account": "200.005"
        }),
        // Sum mismatch (underpaid).
        json!({
            "payments": [{ "payment_method_id": method_id, "amount": "100.00" }],
            "on_account": "50.00"
        }),
        // Sum mismatch (overpaid).
        json!({
            "payments": [{ "payment_method_id": method_id, "amount": "100.00" }],
            "on_account": "150.00"
        }),
    ];

    for payload in invalid_payloads {
        let res = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                    .header("cookie", &cookie)
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "expected 422 for payload {payload}"
        );
        assert_eq!(
            res.headers().get("content-type").unwrap(),
            "application/problem+json"
        );
    }

    // No side effects after rejected requests.
    assert_eq!(
        catalog::get_product(&pool, corn).await.unwrap().stock,
        Some(dec!(0))
    );
    assert_eq!(
        payments::get_wallet(&pool, wallet_id)
            .await
            .unwrap()
            .balance,
        dec!(0.00)
    );
    assert_eq!(
        purchases::get_purchase(&pool, draft_id)
            .await
            .unwrap()
            .status,
        PurchaseStatus::Draft
    );
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        supplier_accounts::list_entries_in(
            &mut conn,
            supplier_id,
            organox::supplier_accounts::model::StatementOrder::OldestFirst,
            100,
            0,
        )
        .await
        .unwrap()
        .0
        .is_empty()
    );
}

#[sqlx::test]
async fn on_account_purchase_auto_applies_prepaid_supplier_credit_oldest_first(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "acct-credit", Role::Manager).await;
    // Cap of 200.00 also verifies advance credit lowers exposure before authorization.
    let supplier_id = seed_supplier_with_limit(&pool, "Advance Mill", Some(dec!(200.00))).await;
    let flour = seed_good(&pool, "Flour").await;
    let (wallet_id, method_id) = seed_wallet_and_method(&pool, "Bank", "Transfer").await;

    // Two unallocated prepayments: 150.00 (older) and 200.00 (newer) -> balance -350.00, unapplied 350.00.
    let pay1_entry = prepay_supplier(
        &pool,
        wallet_id,
        method_id,
        supplier_id,
        dec!(150.00),
        actor,
    )
    .await;
    let pay2_entry = prepay_supplier(
        &pool,
        wallet_id,
        method_id,
        supplier_id,
        dec!(200.00),
        actor,
    )
    .await;

    let pos_before = supplier_accounts::account_position(&pool, supplier_id)
        .await
        .unwrap();
    assert_eq!(pos_before.balance, dec!(-350.00));
    assert_eq!(pos_before.available_credit, dec!(350.00));

    let router = app(pool.clone());
    let cookie = login_cookie(&router, "acct-credit", &password).await;

    // Purchase 1: 250.00 on account -> fully covered by oldest-first credit (150.00 from pay1 + 100.00 from pay2).
    let p1 = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(5), dec!(50.00)).await;
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{p1}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "payments": [], "on_account": "250.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let done1 = json_body(res).await;
    assert_eq!(done1["total"], "250.00");
    assert_eq!(done1["credit_applied"], "250.00");

    let allocs1: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT la.source_line_id, la.amount
         FROM ledger_allocations la
         JOIN journal_lines tl ON tl.id = la.target_line_id
         JOIN journal_entries tl_je ON tl_je.id = tl.entry_id
         WHERE tl_je.purchase_id = $1
         ORDER BY la.created_at ASC, la.id ASC",
    )
    .bind(p1)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        allocs1,
        vec![(pay1_entry, dec!(150.00)), (pay2_entry, dec!(100.00))]
    );

    let pos_mid = supplier_accounts::account_position(&pool, supplier_id)
        .await
        .unwrap();
    assert_eq!(pos_mid.balance, dec!(-100.00));
    assert_eq!(pos_mid.available_credit, dec!(100.00));
    assert_eq!(pos_mid.outstanding_total, dec!(0.00));
    assert!(pos_mid.is_consistent());

    // Purchase 2: 300.00 on account (exposure -100 + 300 = 200 == credit_limit) -> applies remaining 100.00 from pay2.
    let p2 = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(6), dec!(50.00)).await;
    let res = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{p2}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "payments": [], "on_account": "300.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let done2 = json_body(res).await;
    assert_eq!(done2["total"], "300.00");
    assert_eq!(done2["credit_applied"], "100.00");

    let allocs2: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT la.source_line_id, la.amount
         FROM ledger_allocations la
         JOIN journal_lines tl ON tl.id = la.target_line_id
         JOIN journal_entries tl_je ON tl_je.id = tl.entry_id
         WHERE tl_je.purchase_id = $1
         ORDER BY la.created_at ASC, la.id ASC",
    )
    .bind(p2)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(allocs2, vec![(pay2_entry, dec!(100.00))]);

    let pos_after = supplier_accounts::account_position(&pool, supplier_id)
        .await
        .unwrap();
    assert_eq!(pos_after.balance, dec!(200.00));
    assert_eq!(pos_after.available_credit, dec!(0.00));
    assert_eq!(pos_after.outstanding_total, dec!(200.00));
    assert!(pos_after.is_consistent());

    let supplier = suppliers::get_supplier(&pool, supplier_id).await.unwrap();
    assert_eq!(supplier.balance, dec!(200.00));
    assert_eq!(supplier.available_credit, dec!(0.00));
}

#[sqlx::test]
async fn a_busy_supplier_account_answers_409_without_partial_writes(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "busy-supp", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Busy Mill").await;
    let flour = seed_good(&pool, "Flour").await;
    let draft_id = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(2), dec!(50.00)).await;

    let router = app(pool.clone());
    let cookie = login_cookie(&router, "busy-supp", &password).await;

    // Another connection holds the supplier ledger account advisory lock.
    let mut holder = pool.begin().await.unwrap();
    supplier_accounts::lock_supplier(&mut holder, supplier_id)
        .await
        .unwrap();

    let response = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        router.oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "payments": [], "on_account": "100.00" }).to_string(),
                ))
                .unwrap(),
        ),
    )
    .await
    .expect("completion never answered: the supplier lock wait is not bounded")
    .unwrap();

    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "application/problem+json"
    );
    let body = json_body(response).await;
    assert_eq!(body["detail"], "the supplier account is busy, retry");

    holder.rollback().await.unwrap();

    // Nothing was written: purchase stays draft, stock stays 0, balance stays 0.
    assert_eq!(
        purchases::get_purchase(&pool, draft_id)
            .await
            .unwrap()
            .status,
        PurchaseStatus::Draft
    );
    assert_eq!(
        catalog::get_product(&pool, flour).await.unwrap().stock,
        Some(dec!(0))
    );
    let pos = supplier_accounts::account_position(&pool, supplier_id)
        .await
        .unwrap();
    assert_eq!(pos.balance, Decimal::ZERO);
    assert_eq!(pos.available_credit, Decimal::ZERO);
}

#[sqlx::test]
async fn on_account_purchase_rejects_deactivated_supplier_without_partial_writes(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "inactive-onacct", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Closed Mill").await;
    let flour = seed_good(&pool, "Flour").await;
    let draft_id = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(2), dec!(50.00)).await;

    suppliers::deactivate_supplier(&pool, supplier_id)
        .await
        .unwrap();

    let router = app(pool.clone());
    let cookie = login_cookie(&router, "inactive-onacct", &password).await;

    let response = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "payments": [], "on_account": "100.00" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "application/problem+json"
    );
    let body = json_body(response).await;
    assert_eq!(
        body["detail"],
        "the supplier is deactivated and cannot be used for a purchase"
    );

    assert_eq!(
        purchases::get_purchase(&pool, draft_id)
            .await
            .unwrap()
            .status,
        PurchaseStatus::Draft
    );
    assert_eq!(
        catalog::get_product(&pool, flour).await.unwrap().stock,
        Some(dec!(0))
    );
    let pos = supplier_accounts::account_position(&pool, supplier_id)
        .await
        .unwrap();
    assert_eq!(pos.balance, Decimal::ZERO);
    assert_eq!(pos.available_credit, Decimal::ZERO);
}

#[sqlx::test]
async fn cash_purchase_for_inactive_supplier_returns_409_even_with_invalid_payments(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "inactive-cash-prec", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Closed Cash Mill").await;
    let flour = seed_good(&pool, "Flour").await;
    let (wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let draft_id = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(2), dec!(50.00)).await;

    suppliers::deactivate_supplier(&pool, supplier_id)
        .await
        .unwrap();

    let router = app(pool.clone());
    let cookie = login_cookie(&router, "inactive-cash-prec", &password).await;

    // 1. Deactivated supplier + payment sum mismatch -> 409 SupplierInactive (baseline precedence).
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "10.00" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(
        res.headers().get("content-type").unwrap(),
        "application/problem+json"
    );
    let body = json_body(res).await;
    assert_eq!(
        body["detail"],
        "the supplier is deactivated and cannot be used for a purchase"
    );

    // 2. Deactivated supplier + unknown/unavailable payment method -> 409 SupplierInactive.
    let res = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": Uuid::now_v7(), "amount": "100.00" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let body = json_body(res).await;
    assert_eq!(
        body["detail"],
        "the supplier is deactivated and cannot be used for a purchase"
    );

    // Rejected calls leave draft, stock, and wallet untouched.
    assert_eq!(
        purchases::get_purchase(&pool, draft_id)
            .await
            .unwrap()
            .status,
        PurchaseStatus::Draft
    );
    assert_eq!(
        catalog::get_product(&pool, flour).await.unwrap().stock,
        Some(dec!(0))
    );
    assert_eq!(
        payments::get_wallet(&pool, wallet_id)
            .await
            .unwrap()
            .balance,
        dec!(0.00)
    );
}

#[sqlx::test]
async fn http_purchases_enforce_summed_quantity_total_and_payment_ceilings(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "buyer", Role::Owner).await;
    let flour = seed_good(&pool, "Flour").await;
    let supplier = seed_supplier(&pool, "Mill").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "buyer", &password).await;

    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, draft_id, Some(supplier))
        .await
        .unwrap();

    // Two adds of 600_000_000 for the same product exceed numeric(12,3) -> second returns 422, not 500.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/items"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "product_id": flour,
                        "quantity": "600000000",
                        "unit_cost": "1.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/items"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "product_id": flour,
                        "quantity": "600000000",
                        "unit_cost": "1.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Updating the line so quantity * unit_cost exceeds numeric(14,2) -> 422, not 500.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{draft_id}/items/{flour}"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "quantity": "200000",
                        "unit_cost": "10000000.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Completing with two Decimal::MAX payments -> 422, never panics.
    let max = Decimal::MAX.to_string();
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [
                            { "payment_method_id": method_id, "amount": max },
                            { "payment_method_id": method_id, "amount": max }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Completing with on_account = Decimal::MAX -> 422, never panics.
    let res = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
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
}

#[sqlx::test]
async fn midpoint_rounding_and_line_subtotal_sum_stay_consistent_between_db_and_rust(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "round", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Rounding Mill").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let p_mid = seed_good(&pool, "Midpoint Grain").await;
    let p_a = seed_good(&pool, "Herb A").await;
    let p_b = seed_good(&pool, "Herb B").await;
    assign_gram_unit(&pool, p_mid).await;
    assign_gram_unit(&pool, p_a).await;
    assign_gram_unit(&pool, p_b).await;

    let router = app(pool.clone());
    let cookie = login_cookie(&router, "round", &password).await;

    // 1. 1.500 * 1.07 = 1.605 -> 1.61 in DB refresh_total, GET response, and complete().
    let draft1 =
        prepare_http_draft(&pool, actor, supplier_id, p_mid, dec!(1.500), dec!(1.07)).await;
    let db_total1: Decimal = sqlx::query_scalar("SELECT total FROM purchases WHERE id = $1")
        .bind(draft1)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(db_total1, dec!(1.61));

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{draft1}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body1 = json_body(res).await;
    assert_eq!(body1["items"][0]["subtotal"], "1.61");
    assert_eq!(body1["total"], "1.61");

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft1}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "1.61" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let done1 = json_body(res).await;
    assert_eq!(done1["total"], "1.61");

    // 2. Two 0.500 * 1.01 = 0.505 lines -> "0.51" + "0.51" = "1.02" in DB, GET, and complete().
    let draft2 = prepare_http_draft(&pool, actor, supplier_id, p_a, dec!(0.500), dec!(1.01)).await;
    purchases::add_item(&pool, draft2, p_b, dec!(0.500), dec!(1.01))
        .await
        .unwrap();

    let db_total2: Decimal = sqlx::query_scalar("SELECT total FROM purchases WHERE id = $1")
        .bind(draft2)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(db_total2, dec!(1.02));

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{draft2}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body2 = json_body(res).await;
    assert_eq!(body2["items"][0]["subtotal"], "0.51");
    assert_eq!(body2["items"][1]["subtotal"], "0.51");
    assert_eq!(body2["total"], "1.02");

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft2}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "1.02" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let done2 = json_body(res).await;
    assert_eq!(done2["total"], "1.02");

    // 3. Frozen purchases.total: a historical completed purchase whose stored total
    //    differs from the per-line sum formula must return its frozen total on get
    //    and list endpoints rather than recomputing.
    let legacy_purchase = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, status, supplier_id, created_by)
         VALUES ($1, 'draft', $2, $3)",
    )
    .bind(legacy_purchase)
    .bind(supplier_id)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    for prod in [p_a, p_b] {
        sqlx::query(
            "INSERT INTO purchase_items
                (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)
             VALUES ($1, $2, $3, 'Product', NULL, 'unit', 0.500, 1.01)",
        )
        .bind(Uuid::now_v7())
        .bind(legacy_purchase)
        .bind(prod)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "UPDATE purchases
         SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'),
             supplier_name = 'Rounding Mill', total = 1.01,
             completed_by = $2, completed_at = now()
         WHERE id = $1",
    )
    .bind(legacy_purchase)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    let fetched = purchases::get_purchase(&pool, legacy_purchase)
        .await
        .unwrap();
    assert_eq!(fetched.total(), dec!(1.01));

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{legacy_purchase}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let legacy_detail = json_body(res).await;
    assert_eq!(legacy_detail["total"], "1.01");

    let res = router
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/purchases")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let list_body = json_body(res).await;
    let listed = list_body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"].as_str() == Some(legacy_purchase.to_string().as_str()))
        .expect("legacy purchase in list");
    assert_eq!(listed["total"], "1.01");
}

// --- Purchase date & full-ledger search ---------------------------------

#[sqlx::test]
async fn http_purchase_date_update_and_completion_contract(pool: PgPool) {
    let (_, password) = seed_user(&pool, "dates", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Norte SRL").await;
    let flour = seed_good(&pool, "Flour 25kg").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool);
    let cookie = login_cookie(&router, "dates", &password).await;

    // 1. Open draft has a default YYYY-MM-DD purchase_date.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/purchases/draft")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let draft_id = json_body(res).await["id"].as_str().unwrap().to_string();

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{draft_id}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let detail = json_body(res).await;
    let initial_date = detail["purchase_date"]
        .as_str()
        .expect("draft exposes purchase_date");
    assert_eq!(initial_date.len(), 10);

    // 2. PUT /purchases/{id}/date updates draft purchase_date.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{draft_id}/date"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "purchase_date": "2026-05-10" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    // Invalid date -> 422, stored value unchanged.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{draft_id}/date"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "purchase_date": "not-a-date" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Attach supplier & item, complete without purchase_date -> keeps "2026-05-10".
    let _ = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{draft_id}/supplier"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "supplier_id": supplier_id }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let _ = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/items"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": flour, "quantity": "2", "unit_cost": "100.00" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "payments": [{ "payment_method_id": method_id, "amount": "200.00" }] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{draft_id}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(json_body(res).await["purchase_date"], "2026-05-10");

    // Completed purchase date cannot be updated -> 409.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{draft_id}/date"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "purchase_date": "2026-05-12" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);

    // 3. Completing a second draft with explicit purchase_date overrides it atomically.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/purchases/draft")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let draft2_id = json_body(res).await["id"].as_str().unwrap().to_string();
    let _ = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{draft2_id}/supplier"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "supplier_id": supplier_id }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let _ = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft2_id}/items"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "product_id": flour, "quantity": "1", "unit_cost": "50.00" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft2_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "50.00" }],
                        "purchase_date": "2026-04-20"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{draft2_id}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(json_body(res).await["purchase_date"], "2026-04-20");

    // 4. Discarded draft is physically deleted: subsequent GET, PUT, complete,
    //    and cancel return 404, while cancelling a completed purchase returns 409.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/purchases/draft")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let draft3_id = json_body(res).await["id"].as_str().unwrap().to_string();
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft3_id}/cancel"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{draft3_id}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/purchases/{draft3_id}/date"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "purchase_date": "2026-05-01" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft3_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(json!({ "payments": [] }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft3_id}/cancel"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let res = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/cancel"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
}

#[sqlx::test]
async fn http_purchase_list_supplier_and_product_sku_search(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "search", Role::Manager).await;
    let norte = suppliers::create_supplier(
        &pool,
        CreateSupplierInput {
            name: "Distribuidora del Norte SRL".into(),
            tax_id: Some("30-71122334-9".into()),
            phone: None,
            email: None,
            credit_limit: None,

            payment_term_days: None,
        },
    )
    .await
    .unwrap();
    let sur = suppliers::create_supplier(
        &pool,
        CreateSupplierInput {
            name: "Molinos del Sur SA".into(),
            tax_id: Some("30-99887766-1".into()),
            phone: None,
            email: None,
            credit_limit: None,

            payment_term_days: None,
        },
    )
    .await
    .unwrap();
    let beans = catalog::create_product(
        &pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: Some("CAF-001".into()),
            barcode: None,
            name: "Espresso Beans 1kg".into(),
            description: None,
            cost: None,
            price: Some(dec!(500.00)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .unwrap();
    let oat = catalog::create_product(
        &pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: Some("OAT-250".into()),
            barcode: None,
            name: "Organic Oat Milk".into(),
            description: None,
            cost: None,
            price: Some(dec!(200.00)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .unwrap();
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    // Purchase 1: Norte + Espresso Beans (CAF-001)
    let p1 = prepare_http_draft(&pool, actor, norte, beans, dec!(2), dec!(100.00)).await;
    purchases::complete(
        &pool,
        p1,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(200.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap();

    // Purchase 2: Sur + Organic Oat Milk (OAT-250)
    let p2 = prepare_http_draft(&pool, actor, sur, oat, dec!(3), dec!(50.00)).await;
    purchases::complete(
        &pool,
        p2,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(150.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap();

    let router = app(pool);
    let cookie = login_cookie(&router, "search", &password).await;

    // product_sku is exposed on items
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{p1}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let detail = json_body(res).await;
    assert_eq!(detail["items"][0]["product_sku"], "CAF-001");

    // supplier_search by name
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/purchases?status=completed&supplier_search=norte")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["id"], p1.to_string());

    // supplier_search by tax_id
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/purchases?status=completed&supplier_search=99887766")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["id"], p2.to_string());

    // product_search by SKU (case-insensitive)
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/purchases?status=completed&product_search=oat-250")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["id"], p2.to_string());
    assert_eq!(body["items"][0]["items"][0]["product_sku"], "OAT-250");

    // product_search by product name
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/purchases?status=completed&product_search=espresso")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["id"], p1.to_string());

    // Combined filters + offset beyond page exercises count_purchases fallback.
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/purchases?status=completed&supplier_search=sur&product_search=oat&offset=10")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["items"].as_array().unwrap().len(), 0);
    assert_eq!(body["total"], 1);

    // Non-matching combination returns 0.
    let res = router
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/purchases?status=completed&supplier_search=norte&product_search=oat")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["total"], 0);
    assert_eq!(body["items"].as_array().unwrap().len(), 0);
}

#[sqlx::test]
async fn supplier_search_treats_like_metacharacters_literally(pool: PgPool) {
    // Regression probe (S3): '%' and '_' in supplier_search must match literally,
    // not as SQL LIKE wildcards.
    let (actor, _password) = seed_user(&pool, "esc", Role::Manager).await;
    let promo = suppliers::create_supplier(
        &pool,
        CreateSupplierInput {
            name: "Promo 50% _SA".into(),
            tax_id: None,
            phone: None,
            email: None,
            credit_limit: None,

            payment_term_days: None,
        },
    )
    .await
    .unwrap();
    let plain = seed_supplier(&pool, "Regular Supplier SA").await;
    let good = seed_good(&pool, "Escape Goods").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let p1 = prepare_http_draft(&pool, actor, promo, good, dec!(1), dec!(10.00)).await;
    purchases::complete(
        &pool,
        p1,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(10.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap();

    let p2 = prepare_http_draft(&pool, actor, plain, good, dec!(1), dec!(10.00)).await;
    purchases::complete(
        &pool,
        p2,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(10.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap();

    let (_, total) = organox::purchases::service::list_purchases(
        &pool,
        Some(PurchaseStatus::Completed),
        None,
        Some("%"),
        None,
        50,
        0,
    )
    .await
    .unwrap();
    assert_eq!(total, 1);

    let (_, total) = organox::purchases::service::list_purchases(
        &pool,
        Some(PurchaseStatus::Completed),
        None,
        Some("50% _S"),
        None,
        50,
        0,
    )
    .await
    .unwrap();
    assert_eq!(total, 1);
}

/// Supplier and product boxes fold accents and accept the words in any order,
/// including words that match different fields of the same record.
#[sqlx::test]
async fn supplier_and_product_search_fold_accents_and_ignore_word_order(pool: PgPool) {
    let (actor, _password) = seed_user(&pool, "accent", Role::Manager).await;
    let supplier = suppliers::create_supplier(
        &pool,
        CreateSupplierInput {
            name: "Azúcar Chango".into(),
            tax_id: None,
            phone: None,
            email: None,
            credit_limit: None,

            payment_term_days: None,
        },
    )
    .await
    .unwrap();
    let good = seed_product_with_sku(&pool, "Azúcar Negra", Some("AZ-100")).await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let purchase = prepare_http_draft(&pool, actor, supplier, good, dec!(1), dec!(100.00)).await;
    purchases::complete(
        &pool,
        purchase,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method_id,
            amount: dec!(100.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap();

    for (supplier_search, product_search, expected) in [
        (Some("azucar"), None, 1),
        (Some("chango azucar"), None, 1),
        (Some("azucar norte"), None, 0),
        (None, Some("azucar"), 1),
        (None, Some("negra azucar"), 1),
        (None, Some("az-100 azucar"), 1),
    ] {
        let (_, total) = organox::purchases::service::list_purchases(
            &pool,
            Some(PurchaseStatus::Completed),
            None,
            supplier_search,
            product_search,
            50,
            0,
        )
        .await
        .unwrap();
        assert_eq!(
            total, expected,
            "supplier={supplier_search:?} product={product_search:?}"
        );
    }
}

// --- External document reference (S1-S4) --------------------------------

async fn post_json_status(
    router: &axum::Router,
    cookie: &str,
    uri: &str,
    body: Value,
) -> StatusCode {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("cookie", cookie)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    router.clone().oneshot(request).await.unwrap().status()
}

async fn put_json_status(
    router: &axum::Router,
    cookie: &str,
    uri: &str,
    body: Value,
) -> StatusCode {
    let request = Request::builder()
        .method("PUT")
        .uri(uri)
        .header("cookie", cookie)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    router.clone().oneshot(request).await.unwrap().status()
}

async fn get_json(router: &axum::Router, cookie: &str, uri: &str) -> (StatusCode, Value) {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .header("cookie", cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    (status, json_body(response).await)
}

async fn open_http_draft(router: &axum::Router, cookie: &str) -> String {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/purchases/draft")
                .header("cookie", cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    json_body(response).await["id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The supplier's own document number is optional free text: a draft accepts,
/// normalizes, truncates and clears it; completion keeps it when the request
/// omits the field, and a closed purchase keeps it frozen.
#[sqlx::test]
async fn http_external_reference_draft_update_is_bounded_and_frozen_on_completion(pool: PgPool) {
    let (_actor, password) = seed_user(&pool, "extref", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Norte SRL").await;
    let flour = seed_good(&pool, "Flour 25kg").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "extref", &password).await;

    // 1. A fresh draft reports no reference at all.
    let draft_id = open_http_draft(&router, &cookie).await;
    let (status, detail) =
        get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        detail["external_reference"],
        Value::Null,
        "a draft without a reference must expose null"
    );

    // 2. PUT stores the operator's text trimmed.
    let status = put_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{draft_id}/external-reference"),
        json!({ "external_reference": "  Invoice A 001-000456  " }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(detail["external_reference"], "Invoice A 001-000456");

    // 3. A blank value clears the reference instead of storing whitespace.
    let status = put_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{draft_id}/external-reference"),
        json!({ "external_reference": "   " }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(detail["external_reference"], Value::Null);

    // 4. An over-long reference is truncated at the 120-character bound, not rejected.
    let long_reference = "F".repeat(200);
    let status = put_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{draft_id}/external-reference"),
        json!({ "external_reference": long_reference }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    let stored = detail["external_reference"]
        .as_str()
        .expect("draft must expose the truncated reference");
    assert_eq!(stored.chars().count(), 120);

    // 5. Completing without the field keeps the draft's reference.
    purchases::set_supplier(
        &pool,
        Uuid::parse_str(&draft_id).unwrap(),
        Some(supplier_id),
    )
    .await
    .unwrap();
    purchases::add_item(
        &pool,
        Uuid::parse_str(&draft_id).unwrap(),
        flour,
        dec!(1),
        dec!(100.00),
    )
    .await
    .unwrap();
    let status = post_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{draft_id}/complete"),
        json!({ "payments": [{ "payment_method_id": method_id, "amount": "100.00" }] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(
        detail["external_reference"].as_str().map(str::len),
        Some(120),
        "completion without the field must preserve the draft's reference"
    );

    // 6. A closed purchase keeps the reference frozen.
    let status = put_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{draft_id}/external-reference"),
        json!({ "external_reference": "Late edit" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(
        detail["external_reference"].as_str().map(str::len),
        Some(120)
    );

    // 7. An unknown purchase answers 404, not a silent success.
    let status = put_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{}/external-reference", Uuid::now_v7()),
        json!({ "external_reference": "ghost" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 8. Draft-only: a discarded draft is physically deleted -> 404.
    let discarded_id = open_http_draft(&router, &cookie).await;
    let status = post_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{discarded_id}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let status = put_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{discarded_id}/external-reference"),
        json!({ "external_reference": "Late edit" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Completion may override or clear the reference, duplicates per supplier are
/// allowed, and `supplier_search` finds purchases by their reference with a
/// `total` that matches the items on every page.
#[sqlx::test]
async fn http_external_reference_completion_override_and_supplier_search(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "extref2", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Norte SRL").await;
    let flour = seed_good(&pool, "Flour 25kg").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "extref2", &password).await;

    async fn complete_draft(
        router: &axum::Router,
        cookie: &str,
        draft_id: &Uuid,
        method_id: Uuid,
        body: Value,
    ) -> StatusCode {
        post_json_status(
            router,
            cookie,
            &format!("/api/v1/purchases/{draft_id}/complete"),
            json!({
                "payments": [{ "payment_method_id": method_id, "amount": "100.00" }],
                "external_reference": body,
            }),
        )
        .await
    }

    // Purchase 1: completion records the reference directly.
    let p1 = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(1), dec!(100.00)).await;
    let status = complete_draft(&router, &cookie, &p1, method_id, json!("A 001-000456")).await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{p1}")).await;
    assert_eq!(detail["external_reference"], "A 001-000456");

    // Purchase 2: an explicit completion value overrides the draft's reference.
    let p2 = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(1), dec!(100.00)).await;
    let status = put_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{p2}/external-reference"),
        json!({ "external_reference": "draft value" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let status = complete_draft(&router, &cookie, &p2, method_id, json!("  B 777  ")).await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{p2}")).await;
    assert_eq!(detail["external_reference"], "B 777");

    // Purchase 3: a blank completion value clears the draft's reference.
    let p3 = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(1), dec!(100.00)).await;
    let status = put_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{p3}/external-reference"),
        json!({ "external_reference": "draft value" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let status = complete_draft(&router, &cookie, &p3, method_id, json!("   ")).await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{p3}")).await;
    assert_eq!(detail["external_reference"], Value::Null);

    // Purchase 4: JSON null on completion preserves the draft's reference.
    let p4 = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(1), dec!(100.00)).await;
    let status = put_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{p4}/external-reference"),
        json!({ "external_reference": "kept on complete" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let status = complete_draft(&router, &cookie, &p4, method_id, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{p4}")).await;
    assert_eq!(detail["external_reference"], "kept on complete");

    // Purchase 5: the same reference may repeat for the same supplier.
    let p5 = prepare_http_draft(&pool, actor, supplier_id, flour, dec!(1), dec!(100.00)).await;
    let status = complete_draft(&router, &cookie, &p5, method_id, json!("A 001-000456")).await;
    assert_eq!(status, StatusCode::OK);

    // supplier_search finds both duplicates by their reference.
    let (status, body) = get_json(
        &router,
        &cookie,
        "/api/v1/purchases?status=completed&supplier_search=001-000456",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 2);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);

    // The same filter past the last page keeps the count consistent.
    let (status, body) = get_json(
        &router,
        &cookie,
        "/api/v1/purchases?status=completed&supplier_search=001-000456&offset=10",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 0);
    assert_eq!(
        body["total"], 2,
        "count_purchases must match the reference predicate used by list_purchases"
    );

    // A reference that nobody stored finds nothing.
    let (status, body) = get_json(
        &router,
        &cookie,
        "/api/v1/purchases?status=completed&supplier_search=999-999999",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 0);
}

/// The reference route is behind the session, rejects a malformed body without
/// touching stored data, clears on an explicit JSON `null`, bounds a multi-byte
/// value on completion at a character boundary, and searches the column
/// literally: `%` and `_` are text, not wildcards.
#[sqlx::test]
async fn http_external_reference_auth_null_clear_complete_truncation_and_search_edges(
    pool: PgPool,
) {
    let (_actor, password) = seed_user(&pool, "extref3", Role::Manager).await;
    let supplier_id = seed_supplier(&pool, "Norte SRL").await;
    let flour = seed_good(&pool, "Flour 25kg").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "extref3", &password).await;

    async fn anonymous_put(router: &axum::Router, uri: &str, body: Value) -> StatusCode {
        let request = Request::builder()
            .method("PUT")
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        router.clone().oneshot(request).await.unwrap().status()
    }

    let draft_id = open_http_draft(&router, &cookie).await;
    let reference_uri = format!("/api/v1/purchases/{draft_id}/external-reference");

    // 1. A stored value survives an unauthenticated write attempt.
    let status = put_json_status(
        &router,
        &cookie,
        &reference_uri,
        json!({ "external_reference": "Invoice 001" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let status = anonymous_put(
        &router,
        &reference_uri,
        json!({ "external_reference": "hijacked" }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the route must require a session"
    );
    let (status, detail) =
        get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        detail["external_reference"], "Invoice 001",
        "an unauthenticated request must not change stored data"
    );

    // 2. A malformed body is rejected as 422 without changing stored data.
    let status = put_json_status(
        &router,
        &cookie,
        &reference_uri,
        json!({ "external_reference": 42 }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(
        detail["external_reference"], "Invoice 001",
        "a rejected body must not change stored data"
    );

    // 3. An explicit JSON null clears the reference.
    let status = put_json_status(
        &router,
        &cookie,
        &reference_uri,
        json!({ "external_reference": null }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(detail["external_reference"], Value::Null);

    // 4. A supplier-less draft is found by its reference, and the list exposes
    //    the field instead of hiding it behind the supplier filter.
    let bare_actor = seed_actor(&pool, "bare-buyer").await;
    let (bare_draft, _) = purchases::open_draft(&pool, bare_actor).await.unwrap();
    purchases::set_external_reference(&pool, bare_draft, Some("Invoice B 900-000001"))
        .await
        .unwrap();

    let (status, body) = get_json(
        &router,
        &cookie,
        "/api/v1/purchases?supplier_search=900-000001",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], bare_draft.to_string());
    assert_eq!(items[0]["external_reference"], "Invoice B 900-000001");
    assert!(
        items[0]["supplier_id"].is_null() && items[0]["supplier_name"].is_null(),
        "the matched draft has no supplier at all, got: {}",
        items[0]
    );

    let (status, body) = get_json(
        &router,
        &cookie,
        "/api/v1/purchases?supplier_search=900-000001&offset=10",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().unwrap().len(), 0);
    assert_eq!(body["total"], 1);

    // 5. Completion bounds a multi-byte reference on a character boundary.
    purchases::set_supplier(
        &pool,
        Uuid::parse_str(&draft_id).unwrap(),
        Some(supplier_id),
    )
    .await
    .unwrap();
    purchases::add_item(
        &pool,
        Uuid::parse_str(&draft_id).unwrap(),
        flour,
        dec!(1),
        dec!(100.00),
    )
    .await
    .unwrap();
    let status = post_json_status(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{draft_id}/complete"),
        json!({
            "payments": [{ "payment_method_id": method_id, "amount": "100.00" }],
            "external_reference": "ñ".repeat(130),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    let stored = detail["external_reference"]
        .as_str()
        .expect("completion must keep the reference it was given");
    assert_eq!(
        stored.chars().count(),
        120,
        "completion must bound the reference by characters"
    );
    assert_eq!(
        stored.len(),
        240,
        "the cut must land on a character boundary, not inside a code point"
    );

    // 6. `%` and `_` typed in the search box are literal text, not wildcards.
    let wild_actor = seed_actor(&pool, "wild-buyer").await;
    let (wild_draft, _) = purchases::open_draft(&pool, wild_actor).await.unwrap();
    purchases::set_external_reference(&pool, wild_draft, Some("Invoice C 50%_X"))
        .await
        .unwrap();

    let (status, body) = get_json(&router, &cookie, "/api/v1/purchases?supplier_search=%25").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["total"], 1,
        "a bare `%` must match only references that literally contain one"
    );
    assert_eq!(body["items"][0]["external_reference"], "Invoice C 50%_X");

    let (status, body) = get_json(&router, &cookie, "/api/v1/purchases?supplier_search=_").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["total"], 1,
        "a bare `_` must match only references that literally contain one"
    );
    assert_eq!(body["items"][0]["external_reference"], "Invoice C 50%_X");

    let (status, body) = get_json(
        &router,
        &cookie,
        "/api/v1/purchases?supplier_search=50%25_X",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["external_reference"], "Invoice C 50%_X");
}

#[sqlx::test]
async fn purchase_due_date_defaults_smart_shift_override_and_open_account_exposure(pool: PgPool) {
    let (_actor, pw) = seed_user(&pool, "duedate", Role::Owner).await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "duedate", &pw).await;

    // 1. open_draft uses configured app_settings.timezone for purchase_date.
    organox::settings::repository::update(&pool, Some("Pacific/Kiritimati"), None, None, None)
        .await
        .unwrap();
    let east_actor = seed_actor(&pool, "east-buyer").await;
    let (east_draft, _) = purchases::open_draft(&pool, east_actor).await.unwrap();
    let east_date = purchases::get_purchase(&pool, east_draft)
        .await
        .unwrap()
        .purchase_date;

    organox::settings::repository::update(&pool, Some("Pacific/Niue"), None, None, None)
        .await
        .unwrap();
    let west_actor = seed_actor(&pool, "west-buyer").await;
    let (west_draft, _) = purchases::open_draft(&pool, west_actor).await.unwrap();
    let west_date = purchases::get_purchase(&pool, west_draft)
        .await
        .unwrap()
        .purchase_date;
    assert!((1..=2).contains(&(east_date - west_date).num_days()));

    // Reset timezone to UTC for deterministic assertions below.
    organox::settings::repository::update(&pool, Some("UTC"), None, None, None)
        .await
        .unwrap();

    // Seed two suppliers: one with 30-day term, one without default term.
    let net30_supplier = suppliers::create_supplier(
        &pool,
        CreateSupplierInput {
            name: "Net 30 Supplier".into(),
            tax_id: None,
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: Some(30),
        },
    )
    .await
    .unwrap();
    let no_term_supplier = seed_supplier(&pool, "No Term Supplier").await;
    let product = seed_good(&pool, "Flour").await;
    let (_wallet, _method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let post_status = |uri: String, body: Value| {
        let router = router.clone();
        let cookie = cookie.clone();
        async move {
            let req = Request::builder()
                .method("POST")
                .uri(&uri)
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            router.oneshot(req).await.unwrap().status()
        }
    };

    // Open draft via HTTP and set known purchase_date = 2026-06-01.
    let draft_id = open_http_draft(&router, &cookie).await;

    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{draft_id}/date"),
            json!({ "purchase_date": "2026-06-01" }),
        )
        .await,
        StatusCode::NO_CONTENT
    );

    // 2. Attaching net30_supplier auto-sets due_date = 2026-07-01.
    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{draft_id}/supplier"),
            json!({ "supplier_id": net30_supplier }),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(detail["due_date"], "2026-07-01");

    // 3. Updating purchase_date shifts due_date automatically while untouched.
    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{draft_id}/date"),
            json!({ "purchase_date": "2026-06-10" }),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(detail["due_date"], "2026-07-10");

    // 4. Manual due_date override is preserved when purchase_date changes later.
    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{draft_id}/due-date"),
            json!({ "due_date": "2026-08-15" }),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{draft_id}/date"),
            json!({ "purchase_date": "2026-06-12" }),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(detail["due_date"], "2026-08-15");

    // 5. Attaching a supplier without payment_term_days clears due_date; re-attaching net30 restores default.
    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{draft_id}/supplier"),
            json!({ "supplier_id": no_term_supplier }),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert!(detail["due_date"].is_null());

    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{draft_id}/supplier"),
            json!({ "supplier_id": net30_supplier }),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(detail["due_date"], "2026-07-12");

    // 6. Add item and complete on account omitting due_date -> preserves 2026-07-12.
    assert_eq!(
        post_status(
            format!("/api/v1/purchases/{draft_id}/items"),
            json!({ "product_id": product, "quantity": "2", "unit_cost": "50.00" }),
        )
        .await,
        StatusCode::OK
    );

    assert_eq!(
        post_status(
            format!("/api/v1/purchases/{draft_id}/complete"),
            json!({ "payments": [], "on_account": "100.00" }),
        )
        .await,
        StatusCode::OK
    );

    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{draft_id}")).await;
    assert_eq!(detail["due_date"], "2026-07-12");

    // Closed purchase refuses PUT /due-date with 409 Conflict.
    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{draft_id}/due-date"),
            json!({ "due_date": "2026-09-01" }),
        )
        .await,
        StatusCode::CONFLICT
    );

    // Supplier account open_purchases exposes due_date.
    let (status, account) = get_json(
        &router,
        &cookie,
        &format!("/api/v1/suppliers/{net30_supplier}/account"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(account["outstanding_purchases"][0]["purchase_id"], draft_id);
    assert_eq!(
        account["outstanding_purchases"][0]["due_date"],
        "2026-07-12"
    );

    // 7. Complete tri-state: explicit null clears pre-filled due_date; explicit date overrides it.
    let d2_id = open_http_draft(&router, &cookie).await;
    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{d2_id}/supplier"),
            json!({ "supplier_id": net30_supplier }),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        post_status(
            format!("/api/v1/purchases/{d2_id}/items"),
            json!({ "product_id": product, "quantity": "1", "unit_cost": "10.00" }),
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        post_status(
            format!("/api/v1/purchases/{d2_id}/complete"),
            json!({ "payments": [], "on_account": "10.00", "due_date": null }),
        )
        .await,
        StatusCode::OK
    );
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{d2_id}")).await;
    assert!(detail["due_date"].is_null());

    let d3_id = open_http_draft(&router, &cookie).await;
    assert_eq!(
        put_json_status(
            &router,
            &cookie,
            &format!("/api/v1/purchases/{d3_id}/supplier"),
            json!({ "supplier_id": net30_supplier }),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        post_status(
            format!("/api/v1/purchases/{d3_id}/items"),
            json!({ "product_id": product, "quantity": "1", "unit_cost": "10.00" }),
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        post_status(
            format!("/api/v1/purchases/{d3_id}/complete"),
            json!({ "payments": [], "on_account": "10.00", "due_date": "2027-01-20" }),
        )
        .await,
        StatusCode::OK
    );
    let (_, detail) = get_json(&router, &cookie, &format!("/api/v1/purchases/{d3_id}")).await;
    assert_eq!(detail["due_date"], "2027-01-20");
}

#[sqlx::test]
async fn purchase_operator_actor_ref_covers_draft_deactivated_user_and_restrict_delete(
    pool: PgPool,
) {
    let (_owner_id, owner_pw) = seed_user(&pool, "owner_ops", Role::Owner).await;
    let mgr_pw = test_password();
    let mgr_id = organox::auth::service::create_user(
        &pool,
        Role::Owner,
        "jperez",
        "Juan Perez",
        Some("juan.private@example.com"),
        &mgr_pw,
        Role::Manager,
    )
    .await
    .expect("create manager");

    let supplier_id = seed_supplier(&pool, "Molinos Sur").await;
    let product_id = seed_good(&pool, "Sugar").await;
    let (_wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let router = app(pool.clone());
    let owner_cookie = login_cookie(&router, "owner_ops", &owner_pw).await;
    let mgr_cookie = login_cookie(&router, "jperez", &mgr_pw).await;

    // 1. Draft purchase exposes creator's ActorRef (id + display_name only).
    let draft_id = open_http_draft(&router, &mgr_cookie).await;
    let (status, draft) = get_json(
        &router,
        &mgr_cookie,
        &format!("/api/v1/purchases/{draft_id}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        draft["operator"],
        json!({ "id": mgr_id.to_string(), "display_name": "Juan Perez" })
    );
    assert!(draft.get("operator_email").is_none());

    // Attach supplier + item and complete as manager.
    assert_eq!(
        put_json_status(
            &router,
            &mgr_cookie,
            &format!("/api/v1/purchases/{draft_id}/supplier"),
            json!({ "supplier_id": supplier_id }),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let add_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/items"))
                .header("content-type", "application/json")
                .header("cookie", &mgr_cookie)
                .body(Body::from(
                    json!({ "product_id": product_id, "quantity": "2", "unit_cost": "100.00" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_res.status(), StatusCode::OK);

    let comp_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("content-type", "application/json")
                .header("cookie", &mgr_cookie)
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "200.00" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(comp_res.status(), StatusCode::OK);

    // 2. Deactivate the operator via PATCH /users/{id}: historical purchase
    //    MUST still resolve their ActorRef on both single fetch and list.
    let deact = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/users/{mgr_id}"))
                .header("content-type", "application/json")
                .header("cookie", &owner_cookie)
                .body(Body::from(json!({ "is_active": false }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(deact.status(), StatusCode::OK);

    let (status, single) = get_json(
        &router,
        &owner_cookie,
        &format!("/api/v1/purchases/{draft_id}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        single["operator"],
        json!({ "id": mgr_id.to_string(), "display_name": "Juan Perez" })
    );
    assert_eq!(single["operator"].as_object().unwrap().len(), 2);

    let (status, list) = get_json(
        &router,
        &owner_cookie,
        &format!("/api/v1/purchases?status=completed&supplier_id={supplier_id}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        list["items"][0]["operator"],
        json!({ "id": mgr_id.to_string(), "display_name": "Juan Perez" })
    );

    // 3. A referenced user cannot be deleted out-of-band: ON DELETE RESTRICT
    //    protects the historical actor attribution.
    let err = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(mgr_id)
        .execute(&pool)
        .await
        .expect_err("deleting a referenced operator must be blocked by RESTRICT");
    let db_err = err.as_database_error().expect("database error");
    assert_eq!(db_err.code().as_deref(), Some("23001"));

    let (status, still_there) = get_json(
        &router,
        &owner_cookie,
        &format!("/api/v1/purchases/{draft_id}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        still_there["operator"],
        json!({ "id": mgr_id.to_string(), "display_name": "Juan Perez" })
    );
}

#[sqlx::test]
async fn http_fractional_purchase_line_on_whole_unit_product_is_422(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "buyer", Role::Manager).await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "buyer", &password).await;
    let whole = seed_good(&pool, "Bottles").await;
    let measured = seed_good(&pool, "Flour").await;
    let g: Uuid = "22222222-2222-4222-8222-222222222222".parse().unwrap();
    sqlx::query("UPDATE products SET unit_id = $1 WHERE id = $2")
        .bind(g)
        .bind(measured)
        .execute(&pool)
        .await
        .unwrap();

    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    let add = |product: Uuid, quantity: String| {
        let router = router.clone();
        let cookie = cookie.clone();
        async move {
            let response = router
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/purchases/{draft_id}/items"))
                        .header("cookie", cookie)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({ "product_id": product, "quantity": quantity, "unit_cost": "10.00" })
                                .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            (status, json_body(response).await)
        }
    };

    let (status, detail) = add(whole, "1.5".to_string()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        detail["detail"].as_str().unwrap().contains("whole number"),
        "detail: {detail}"
    );
    assert!(
        purchases::get_purchase(&pool, draft_id)
            .await
            .unwrap()
            .items
            .is_empty(),
        "the rejected line left no trace"
    );

    let (status, _) = add(measured, "1.5".to_string()).await;
    assert_eq!(status, StatusCode::OK);
}

// --- Historical snapshots (S2) ------------------------------------------

async fn seed_supplier_with_tax_id(pool: &PgPool, name: &str, tax_id: Option<&str>) -> Uuid {
    suppliers::create_supplier(
        pool,
        CreateSupplierInput {
            name: name.to_string(),
            tax_id: tax_id.map(str::to_string),
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: None,
        },
    )
    .await
    .expect("supplier")
}

async fn set_supplier_tax_id(pool: &PgPool, id: Uuid, tax_id: &str) {
    suppliers::update_supplier(
        pool,
        id,
        UpdateSupplierInput {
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
    .expect("set supplier tax id");
}

async fn seed_product_with_sku(pool: &PgPool, name: &str, sku: Option<&str>) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: sku.map(str::to_string),
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: None,
            price: Some(dec!(100.00)),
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
        UpdateProductInput {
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

async fn stored_purchase_supplier_tax_id(pool: &PgPool, purchase: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT supplier_tax_id FROM purchases WHERE id = $1")
        .bind(purchase)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored_purchase_item_snapshot(
    pool: &PgPool,
    purchase: Uuid,
) -> (String, Option<String>, String) {
    sqlx::query_as("SELECT product_name, sku, unit_code FROM purchase_items WHERE purchase_id = $1")
        .bind(purchase)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn complete_http_purchase(
    router: &axum::Router,
    cookie: &str,
    purchase_id: Uuid,
    method_id: Uuid,
    amount: &str,
) -> StatusCode {
    post_json_status(
        router,
        cookie,
        &format!("/api/v1/purchases/{purchase_id}/complete"),
        json!({
            "payments": [{ "payment_method_id": method_id, "amount": amount }]
        }),
    )
    .await
}

/// Completed purchases freeze the supplier tax ID and each line's product
/// name, SKU and unit code; later catalog or supplier edits never rewrite them.
#[sqlx::test]
async fn completed_purchase_freezes_supplier_tax_id_and_item_snapshots(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "snap-freeze", Role::Owner).await;
    let supplier = seed_supplier_with_tax_id(&pool, "Molino Norte", Some("TAX-OLD")).await;
    let product = seed_product_with_sku(&pool, "Flour", Some("SKU-OLD")).await;
    assign_unit_by_code(&pool, product, "g").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "snap-freeze", &password).await;

    let purchase = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(100.00)).await;
    let status = complete_http_purchase(&router, &cookie, purchase, method, "100.00").await;
    assert_eq!(status, StatusCode::OK);

    assert_eq!(
        stored_purchase_supplier_tax_id(&pool, purchase)
            .await
            .as_deref(),
        Some("TAX-OLD")
    );
    assert_eq!(
        stored_purchase_item_snapshot(&pool, purchase).await,
        (
            "Flour".to_string(),
            Some("SKU-OLD".to_string()),
            "g".to_string()
        )
    );

    set_supplier_tax_id(&pool, supplier, "TAX-NEW").await;
    update_product_identity(&pool, product, Some("Harina"), Some("SKU-NEW")).await;
    assign_unit_by_code(&pool, product, "unit").await;

    let (status, detail) =
        get_json(&router, &cookie, &format!("/api/v1/purchases/{purchase}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["supplier_name"], "Molino Norte");
    assert_eq!(detail["supplier_tax_id"], "TAX-OLD");
    assert_eq!(detail["items"][0]["product_name"], "Flour");
    assert_eq!(detail["items"][0]["product_sku"], "SKU-OLD");
    assert_eq!(detail["items"][0]["unit_code"], "g");

    let (status, list) = get_json(&router, &cookie, "/api/v1/purchases").await;
    assert_eq!(status, StatusCode::OK);
    let listed = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"].as_str() == Some(purchase.to_string().as_str()))
        .expect("completed purchase in list");
    assert_eq!(listed["supplier_tax_id"], "TAX-OLD");
    assert_eq!(listed["items"][0]["product_name"], "Flour");
    assert_eq!(listed["items"][0]["product_sku"], "SKU-OLD");
    assert_eq!(listed["items"][0]["unit_code"], "g");
}

/// A NULL snapshot must stay NULL: adding a supplier tax ID or product SKU
/// after completion does not retroactively appear on the closed purchase.
#[sqlx::test]
async fn completed_purchase_keeps_null_tax_id_and_sku_after_later_catalog_updates(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "snap-null", Role::Owner).await;
    let supplier = seed_supplier_with_tax_id(&pool, "Molino Norte", None).await;
    let product = seed_product_with_sku(&pool, "Flour", None).await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "snap-null", &password).await;

    let purchase = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(100.00)).await;
    let status = complete_http_purchase(&router, &cookie, purchase, method, "100.00").await;
    assert_eq!(status, StatusCode::OK);

    assert_eq!(stored_purchase_supplier_tax_id(&pool, purchase).await, None);
    assert_eq!(
        stored_purchase_item_snapshot(&pool, purchase).await,
        ("Flour".to_string(), None, "unit".to_string())
    );

    set_supplier_tax_id(&pool, supplier, "TAX-LATE").await;
    update_product_identity(&pool, product, None, Some("SKU-LATE")).await;

    let (status, detail) =
        get_json(&router, &cookie, &format!("/api/v1/purchases/{purchase}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["supplier_tax_id"], Value::Null);
    assert_eq!(detail["items"][0]["product_sku"], Value::Null);
    assert_eq!(detail["items"][0]["product_name"], "Flour");
    assert_eq!(detail["items"][0]["unit_code"], "unit");

    let (status, list) = get_json(&router, &cookie, "/api/v1/purchases").await;
    assert_eq!(status, StatusCode::OK);
    let listed = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"].as_str() == Some(purchase.to_string().as_str()))
        .expect("completed purchase in list");
    assert_eq!(listed["supplier_tax_id"], Value::Null);
    assert_eq!(listed["items"][0]["product_sku"], Value::Null);
}

/// Drafts read live supplier and catalog values; completion captures the
/// then-current values and freezes them.
#[sqlx::test]
async fn draft_reads_live_snapshots_and_completion_captures_them(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "snap-draft", Role::Owner).await;
    let supplier = seed_supplier_with_tax_id(&pool, "Molino Norte", Some("TAX-OLD")).await;
    let product = seed_product_with_sku(&pool, "Flour", Some("SKU-OLD")).await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "snap-draft", &password).await;

    let purchase = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(100.00)).await;

    set_supplier_tax_id(&pool, supplier, "TAX-NEW").await;
    update_product_identity(&pool, product, Some("Harina"), Some("SKU-NEW")).await;
    assign_unit_by_code(&pool, product, "g").await;

    assert_eq!(
        stored_purchase_item_snapshot(&pool, purchase).await,
        (
            "Flour".to_string(),
            Some("SKU-OLD".to_string()),
            "unit".to_string()
        ),
        "add_item stores the catalog at add time; draft reads stay live"
    );
    assert_eq!(stored_purchase_supplier_tax_id(&pool, purchase).await, None);
    let (status, detail) =
        get_json(&router, &cookie, &format!("/api/v1/purchases/{purchase}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["supplier_tax_id"], "TAX-NEW");
    assert_eq!(detail["items"][0]["product_name"], "Harina");
    assert_eq!(detail["items"][0]["product_sku"], "SKU-NEW");
    assert_eq!(detail["items"][0]["unit_code"], "g");

    let status = complete_http_purchase(&router, &cookie, purchase, method, "100.00").await;
    assert_eq!(status, StatusCode::OK);

    assert_eq!(
        stored_purchase_supplier_tax_id(&pool, purchase)
            .await
            .as_deref(),
        Some("TAX-NEW")
    );
    assert_eq!(
        stored_purchase_item_snapshot(&pool, purchase).await,
        (
            "Harina".to_string(),
            Some("SKU-NEW".to_string()),
            "g".to_string()
        )
    );

    set_supplier_tax_id(&pool, supplier, "TAX-AFTER").await;
    update_product_identity(&pool, product, Some("After"), Some("SKU-AFTER")).await;
    assign_unit_by_code(&pool, product, "unit").await;
    let (status, detail) =
        get_json(&router, &cookie, &format!("/api/v1/purchases/{purchase}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["supplier_tax_id"], "TAX-NEW");
    assert_eq!(detail["items"][0]["product_name"], "Harina");
    assert_eq!(detail["items"][0]["product_sku"], "SKU-NEW");
    assert_eq!(detail["items"][0]["unit_code"], "g");
}

// --- Completion idempotency (S4) ----------------------------------------

async fn purchase_stock_movement_count(pool: &PgPool, purchase: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM stock_movements WHERE purchase_id = $1")
        .bind(purchase)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn purchase_journal_entry_count(pool: &PgPool, purchase: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM journal_entries WHERE purchase_id = $1")
        .bind(purchase)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored_purchase_idempotency_key(pool: &PgPool, purchase: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT idempotency_key FROM purchases WHERE id = $1")
        .bind(purchase)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn purchase_status_text(pool: &PgPool, purchase: Uuid) -> String {
    sqlx::query_scalar("SELECT status::text FROM purchases WHERE id = $1")
        .bind(purchase)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn complete_purchase_json(
    router: &axum::Router,
    cookie: &str,
    purchase_id: Uuid,
    body: Value,
) -> (StatusCode, Value) {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{purchase_id}/complete"))
                .header("cookie", cookie)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    (status, json_body(response).await)
}

/// A retried keyed purchase completion returns the original response without
/// a second stock inflow, journal entry, or credit allocation — even after a
/// later supplier payment is allocated to the same purchase. Cost changes are
/// recomputed from current catalog state: pending until applied, then empty.
#[sqlx::test]
async fn keyed_purchase_completion_replays_without_duplicate_writes(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "idem-purch", Role::Manager).await;
    let supplier = seed_supplier(&pool, "Idem Mill").await;
    let product = seed_good(&pool, "Flour").await;
    let (wallet_id, method_id) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    prepay_supplier(&pool, wallet_id, method_id, supplier, dec!(30.00), actor).await;

    let purchase = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(100.00)).await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "idem-purch", &password).await;
    let body = json!({
        "payments": [{ "payment_method_id": method_id, "amount": "50.00" }],
        "on_account": "50.00",
        "idempotency_key": "  purch-retry-1  "
    });

    let (status, first) = complete_purchase_json(&router, &cookie, purchase, body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["total"], "100.00");
    assert_eq!(first["credit_applied"], "30.00");
    assert_eq!(
        first["cost_changes"].as_array().map(Vec::len),
        Some(1),
        "the initial cost change is pending"
    );
    assert_eq!(
        stored_purchase_idempotency_key(&pool, purchase)
            .await
            .as_deref(),
        Some("purch-retry-1"),
        "the key is stored trimmed"
    );

    // A later supplier payment allocated to the same purchase must not change
    // what completion's own credit_applied reported.
    organox::supplier_accounts::service::record_payment(
        &pool,
        supplier,
        organox::supplier_accounts::service::RecordPaymentInput {
            payment_method_id: method_id,
            amount: dec!(20.00),
            allocations: &[(purchase, dec!(20.00))],
            idempotency_key: None,
            reference_number: None,
            note: Some("later payment"),
            actor,
        },
    )
    .await
    .expect("later supplier payment");

    let replay_body = json!({
        "payments": [{ "payment_method_id": method_id, "amount": "50.00" }],
        "on_account": "50.00",
        "idempotency_key": "purch-retry-1"
    });
    let (status, replay) = complete_purchase_json(&router, &cookie, purchase, replay_body).await;
    assert_eq!(status, StatusCode::OK);
    for field in [
        "purchase_id",
        "total",
        "credit_applied",
        "movement_ids",
        "payment_movement_ids",
        "payment_id",
        "payment_doc_number",
        "completed_at",
        "cost_changes",
    ] {
        assert_eq!(
            replay[field], first[field],
            "replayed field {field} must match the original completion"
        );
    }
    assert_eq!(
        replay["credit_applied"], "30.00",
        "later supplier payments must never inflate completion credit_applied"
    );
    assert_eq!(purchase_stock_movement_count(&pool, purchase).await, 1);
    assert_eq!(purchase_journal_entry_count(&pool, purchase).await, 1);
    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(1))
    );

    // Once the operator applies the detected catalog cost, the replay reports
    // no pending cost changes and still writes nothing.
    sqlx::query("UPDATE products SET cost = $2 WHERE id = $1")
        .bind(product)
        .bind(dec!(100.00))
        .execute(&pool)
        .await
        .unwrap();
    let replay_body = json!({
        "payments": [{ "payment_method_id": method_id, "amount": "50.00" }],
        "on_account": "50.00",
        "idempotency_key": "purch-retry-1"
    });
    let (status, applied) = complete_purchase_json(&router, &cookie, purchase, replay_body).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        applied["cost_changes"].as_array().unwrap().is_empty(),
        "applied costs leave no pending change: {applied}"
    );
    assert_eq!(purchase_stock_movement_count(&pool, purchase).await, 1);
    assert_eq!(purchase_journal_entry_count(&pool, purchase).await, 1);
}

#[sqlx::test]
async fn repeating_purchase_completion_without_matching_key_is_conflict(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "idem-repeat", Role::Manager).await;
    let supplier = seed_supplier(&pool, "Repeat Mill").await;
    let product = seed_good(&pool, "Flour").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let purchase = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "idem-repeat", &password).await;

    let (status, _) = complete_purchase_json(
        &router,
        &cookie,
        purchase,
        json!({
            "payments": [{ "payment_method_id": method, "amount": "50.00" }],
            "idempotency_key": "purch-key-a"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    for body in [
        json!({ "payments": [{ "payment_method_id": method, "amount": "50.00" }] }),
        json!({
            "payments": [{ "payment_method_id": method, "amount": "50.00" }],
            "idempotency_key": "purch-key-b"
        }),
    ] {
        let (status, _) = complete_purchase_json(&router, &cookie, purchase, body).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    assert_eq!(purchase_stock_movement_count(&pool, purchase).await, 1);
    assert_eq!(purchase_journal_entry_count(&pool, purchase).await, 1);
}

#[sqlx::test]
async fn reusing_purchase_completion_key_on_another_draft_is_conflict_without_writes(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "idem-cross", Role::Manager).await;
    let supplier = seed_supplier(&pool, "Cross Mill").await;
    let product = seed_good(&pool, "Flour").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "idem-cross", &password).await;

    let first = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let (status, _) = complete_purchase_json(
        &router,
        &cookie,
        first,
        json!({
            "payments": [{ "payment_method_id": method, "amount": "50.00" }],
            "idempotency_key": "shared-purch-key"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let second = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let (status, _) = complete_purchase_json(
        &router,
        &cookie,
        second,
        json!({
            "payments": [{ "payment_method_id": method, "amount": "50.00" }],
            "idempotency_key": "shared-purch-key"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    assert_eq!(purchase_status_text(&pool, second).await, "draft");
    assert_eq!(stored_purchase_idempotency_key(&pool, second).await, None);
    assert_eq!(purchase_stock_movement_count(&pool, second).await, 0);
    assert_eq!(purchase_journal_entry_count(&pool, second).await, 0);
    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(1))
    );
}

#[sqlx::test]
async fn blank_and_overlong_purchase_idempotency_keys_are_unprocessable(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "idem-invalid", Role::Manager).await;
    let supplier = seed_supplier(&pool, "Invalid Mill").await;
    let product = seed_good(&pool, "Flour").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let purchase = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "idem-invalid", &password).await;

    for key in ["".to_string(), "   ".to_string(), "k".repeat(101)] {
        let (status, _) = complete_purchase_json(
            &router,
            &cookie,
            purchase,
            json!({
                "payments": [{ "payment_method_id": method, "amount": "50.00" }],
                "idempotency_key": key
            }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(purchase_status_text(&pool, purchase).await, "draft");
    assert_eq!(stored_purchase_idempotency_key(&pool, purchase).await, None);
    assert_eq!(purchase_stock_movement_count(&pool, purchase).await, 0);
    assert_eq!(purchase_journal_entry_count(&pool, purchase).await, 0);
    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(0))
    );
}

#[sqlx::test]
async fn concurrent_keyed_purchase_completions_commit_once_and_return_the_same_result(
    pool: PgPool,
) {
    let (actor, password) = seed_user(&pool, "idem-race", Role::Manager).await;
    let supplier = seed_supplier(&pool, "Race Mill").await;
    let product = seed_good(&pool, "Flour").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let purchase = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "idem-race", &password).await;
    let body = json!({
        "payments": [{ "payment_method_id": method, "amount": "50.00" }],
        "idempotency_key": "concurrent-purchase-key"
    });

    let (first, second) = tokio::join!(
        complete_purchase_json(&router, &cookie, purchase, body.clone()),
        complete_purchase_json(&router, &cookie, purchase, body)
    );
    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(second.0, StatusCode::OK);
    for field in [
        "purchase_id",
        "doc_number",
        "total",
        "credit_applied",
        "movement_ids",
        "payment_movement_ids",
        "payment_id",
        "payment_doc_number",
        "completed_at",
        "cost_changes",
    ] {
        assert_eq!(first.1[field], second.1[field], "concurrent replay {field}");
    }
    assert_eq!(purchase_stock_movement_count(&pool, purchase).await, 1);
    assert_eq!(purchase_journal_entry_count(&pool, purchase).await, 1);
    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(1))
    );
}

#[sqlx::test]
async fn purchase_doc_numbers_assign_on_completion_skip_drafts_and_preserve_on_replay(
    pool: PgPool,
) {
    let (actor, password) = seed_user(&pool, "buyer-docnum", Role::Manager).await;
    let supplier = seed_supplier(&pool, "DocNum Mill").await;
    let product = seed_good(&pool, "Flour").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "buyer-docnum", &password).await;

    // 1. Open draft has doc_number = null.
    let first_draft =
        prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{first_draft}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let draft_bytes = axum::body::to_bytes(res.into_body(), 1024 * 64)
        .await
        .unwrap();
    let draft_json: Value = serde_json::from_slice(&draft_bytes).unwrap();
    assert!(
        draft_json["doc_number"].is_null(),
        "draft purchase must report null doc_number: {draft_json}"
    );

    // 2. Completing the first purchase assigns doc_number = 1 and exposes it on
    //    completion, detail, and list responses.
    let first_body = json!({
        "payments": [{ "payment_method_id": method, "amount": "50.00" }],
        "idempotency_key": "purchase-docnum-1"
    });
    let (status, first_done) =
        complete_purchase_json(&router, &cookie, first_draft, first_body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first_done["doc_number"].as_i64(), Some(1));

    // 3. Replaying with the same idempotency_key returns doc_number = 1 and
    //    does not advance purchases_doc_number_seq.
    let (status, first_replay) =
        complete_purchase_json(&router, &cookie, first_draft, first_body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first_replay["doc_number"].as_i64(), Some(1));

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{first_draft}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let detail_bytes = axum::body::to_bytes(res.into_body(), 1024 * 64)
        .await
        .unwrap();
    let first_detail: Value = serde_json::from_slice(&detail_bytes).unwrap();
    assert_eq!(first_detail["doc_number"].as_i64(), Some(1));

    // 4. Opening and discarding a draft must not consume a sequence number.
    let discarded_draft =
        prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{discarded_draft}/cancel"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    // 5. Completing the next purchase gets doc_number = 2 (contiguous after 1).
    let second_draft =
        prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let (status, second_done) = complete_purchase_json(
        &router,
        &cookie,
        second_draft,
        json!({
            "payments": [{ "payment_method_id": method, "amount": "50.00" }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second_done["doc_number"].as_i64(), Some(2));

    // 6. GET /api/v1/purchases returns both completed purchases with their doc_numbers.
    let res = router
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/purchases?status=completed")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let list_bytes = axum::body::to_bytes(res.into_body(), 1024 * 64)
        .await
        .unwrap();
    let list_json: Value = serde_json::from_slice(&list_bytes).unwrap();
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
async fn purchase_completion_writes_operational_payment_and_exposes_tenders(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "s5-buyer", Role::Manager).await;
    let supplier = seed_supplier(&pool, "S5 Mill").await;
    let product = seed_good(&pool, "Flour").await;
    let (_cash_wallet, cash_method) = seed_wallet_and_method(&pool, "Cash Box", "Cash").await;
    let (_bank_wallet, bank_method) =
        seed_wallet_and_method(&pool, "Checking", "Bank Transfer").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "s5-buyer", &password).await;

    // 1. Draft reports null payment_id, null payment_doc_number, empty payments, on_account = 0.00.
    let upfront_purchase =
        prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(100.00)).await;
    let (status, draft_json) = get_json(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{upfront_purchase}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(draft_json["payment_id"].is_null());
    assert!(draft_json["payment_doc_number"].is_null());
    assert_eq!(draft_json["payments"].as_array().unwrap().len(), 0);
    assert_eq!(draft_json["on_account"], "0.00");

    // 2. Complete multi-tender upfront purchase with trimmed reference/note and blank -> null.
    let body = json!({
        "payments": [
            {
                "payment_method_id": cash_method,
                "amount": "40.00",
                "reference_number": "   ",
                "note": "  petty cash  "
            },
            {
                "payment_method_id": bank_method,
                "amount": "60.00",
                "reference_number": "  TRF-900  ",
                "note": "   "
            }
        ],
        "idempotency_key": "s5-purch-1"
    });
    let (status, done) =
        complete_purchase_json(&router, &cookie, upfront_purchase, body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let payment_id: Uuid = done["payment_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(done["payment_doc_number"].as_i64(), Some(1));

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
        "SELECT kind, direction, total, supplier_id, purchase_id, journal_entry_id, doc_number
             FROM payments WHERE id = $1",
    )
    .bind(payment_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(payment_row.0, "purchase_payment");
    assert_eq!(payment_row.1, "outflow");
    assert_eq!(payment_row.2, dec!(100.00));
    assert_eq!(payment_row.3, Some(supplier));
    assert_eq!(payment_row.4, Some(upfront_purchase));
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
    assert_eq!(tender_rows[0].2, dec!(40.00));
    assert_eq!(
        tender_rows[0].3.to_string(),
        done["payment_movement_ids"][0].as_str().unwrap()
    );
    assert_eq!(tender_rows[0].4, None);
    assert_eq!(tender_rows[0].5.as_deref(), Some("petty cash"));

    assert_eq!(tender_rows[1].0, 2);
    assert_eq!(tender_rows[1].1, bank_method);
    assert_eq!(tender_rows[1].2, dec!(60.00));
    assert_eq!(
        tender_rows[1].3.to_string(),
        done["payment_movement_ids"][1].as_str().unwrap()
    );
    assert_eq!(tender_rows[1].4.as_deref(), Some("TRF-900"));
    assert_eq!(tender_rows[1].5, None);

    // 3. Idempotent replay returns identical payment_id and doc_number with no extra rows.
    let (status, replay) = complete_purchase_json(&router, &cookie, upfront_purchase, body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["payment_id"], done["payment_id"]);
    assert_eq!(replay["payment_doc_number"], done["payment_doc_number"]);
    let payment_count: i64 = sqlx::query_scalar("SELECT count(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(payment_count, 1);

    // 4. GET /purchases/{id} exposes payments[], on_account, payment_id, payment_doc_number.
    let (status, detail) = get_json(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{upfront_purchase}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["payment_id"], done["payment_id"]);
    assert_eq!(detail["payment_doc_number"], 1);
    assert_eq!(detail["on_account"], "0.00");
    assert_eq!(detail["payments"].as_array().unwrap().len(), 2);
    assert_eq!(detail["payments"][0]["payment_method_name"], "Cash");
    assert_eq!(detail["payments"][0]["wallet_name"], "Cash Box");
    assert_eq!(detail["payments"][0]["amount"], "40.00");
    assert!(detail["payments"][0]["reference_number"].is_null());
    assert_eq!(detail["payments"][0]["note"], "petty cash");
    assert_eq!(
        detail["payments"][1]["payment_method_name"],
        "Bank Transfer"
    );
    assert_eq!(detail["payments"][1]["wallet_name"], "Checking");
    assert_eq!(detail["payments"][1]["amount"], "60.00");
    assert_eq!(detail["payments"][1]["reference_number"], "TRF-900");
    assert!(detail["payments"][1]["note"].is_null());

    // 5. Split purchase (upfront + on_account) records only upfront total in payments table.
    let split_purchase =
        prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(100.00)).await;
    let (status, split_done) = complete_purchase_json(
        &router,
        &cookie,
        split_purchase,
        json!({
            "payments": [{
                "payment_method_id": bank_method,
                "amount": "30.00",
                "reference_number": "SPLIT-TRF"
            }],
            "on_account": "70.00"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let split_payment_id: Uuid = split_done["payment_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(split_done["payment_doc_number"], 2);
    let split_total: Decimal = sqlx::query_scalar("SELECT total FROM payments WHERE id = $1")
        .bind(split_payment_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(split_total, dec!(30.00));

    // 6. GET /purchases list includes payments[], on_account, payment_id, payment_doc_number.
    let (status, list) = get_json(&router, &cookie, "/api/v1/purchases?status=completed").await;
    assert_eq!(status, StatusCode::OK);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["payment_id"], split_done["payment_id"]);
    assert_eq!(items[0]["payment_doc_number"], 2);
    assert_eq!(items[0]["on_account"], "70.00");
    assert_eq!(items[0]["payments"][0]["amount"], "30.00");
    assert_eq!(items[0]["payments"][0]["reference_number"], "SPLIT-TRF");
    assert_eq!(items[1]["payment_id"], done["payment_id"]);
    assert_eq!(items[1]["payment_doc_number"], 1);
    assert_eq!(items[1]["on_account"], "0.00");
    assert_eq!(items[1]["payments"][1]["reference_number"], "TRF-900");
}

#[sqlx::test]
async fn purchase_without_tenders_skips_operational_payment_and_sequence(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "s5-no-tender", Role::Manager).await;
    let supplier = seed_supplier(&pool, "Credit Mill").await;
    let product = seed_good(&pool, "Flour").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "s5-no-tender", &password).await;

    // 1. First upfront purchase gets payment_doc_number = 1.
    let upfront_1 = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let (status, done_1) = complete_purchase_json(
        &router,
        &cookie,
        upfront_1,
        json!({ "payments": [{ "payment_method_id": method, "amount": "50.00" }] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(done_1["payment_doc_number"], 1);

    // 2. 100% on-account purchase creates NO payments row and returns null payment fields.
    let credit_purchase =
        prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(80.00)).await;
    let credit_body = json!({
        "payments": [],
        "on_account": "80.00",
        "idempotency_key": "s5-purch-credit-only"
    });
    let (status, credit_done) =
        complete_purchase_json(&router, &cookie, credit_purchase, credit_body.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(credit_done["payment_id"].is_null());
    assert!(credit_done["payment_doc_number"].is_null());

    // Replay preserves null payment fields.
    let (status, credit_replay) =
        complete_purchase_json(&router, &cookie, credit_purchase, credit_body).await;
    assert_eq!(status, StatusCode::OK);
    assert!(credit_replay["payment_id"].is_null());
    assert!(credit_replay["payment_doc_number"].is_null());

    let (status, credit_detail) = get_json(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{credit_purchase}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(credit_detail["payment_id"].is_null());
    assert!(credit_detail["payment_doc_number"].is_null());
    assert_eq!(credit_detail["payments"].as_array().unwrap().len(), 0);
    assert_eq!(credit_detail["on_account"], "80.00");

    // 3. Zero-total purchase creates NO payments row and returns null payment fields.
    let zero_purchase =
        prepare_http_draft(&pool, actor, supplier, product, dec!(2), dec!(0.00)).await;
    let (status, zero_done) =
        complete_purchase_json(&router, &cookie, zero_purchase, json!({ "payments": [] })).await;
    assert_eq!(status, StatusCode::OK);
    assert!(zero_done["payment_id"].is_null());
    assert!(zero_done["payment_doc_number"].is_null());

    let (status, zero_detail) = get_json(
        &router,
        &cookie,
        &format!("/api/v1/purchases/{zero_purchase}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(zero_detail["payment_id"].is_null());
    assert!(zero_detail["payment_doc_number"].is_null());
    assert_eq!(zero_detail["payments"].as_array().unwrap().len(), 0);
    assert_eq!(zero_detail["on_account"], "0.00");

    // 4. Next upfront purchase gets contiguous payment_doc_number = 2.
    let upfront_2 = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let (status, done_2) = complete_purchase_json(
        &router,
        &cookie,
        upfront_2,
        json!({ "payments": [{ "payment_method_id": method, "amount": "50.00" }] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(done_2["payment_doc_number"], 2);

    let total_payments: i64 = sqlx::query_scalar("SELECT count(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(total_payments, 2);
}

#[sqlx::test]
async fn purchase_completion_validates_tender_text_lengths_with_400(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "s5-len", Role::Manager).await;
    let supplier = seed_supplier(&pool, "Len Mill").await;
    let product = seed_good(&pool, "Flour").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let purchase = prepare_http_draft(&pool, actor, supplier, product, dec!(1), dec!(50.00)).await;
    let router = app(pool.clone());
    let cookie = login_cookie(&router, "s5-len", &password).await;

    // Oversized reference_number (>120 chars) -> 400 Bad Request.
    let (status, _) = complete_purchase_json(
        &router,
        &cookie,
        purchase,
        json!({
            "payments": [{
                "payment_method_id": method,
                "amount": "50.00",
                "reference_number": "r".repeat(121)
            }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Oversized note (>500 chars) -> 400 Bad Request.
    let (status, _) = complete_purchase_json(
        &router,
        &cookie,
        purchase,
        json!({
            "payments": [{
                "payment_method_id": method,
                "amount": "50.00",
                "note": "n".repeat(501)
            }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    assert_eq!(purchase_status_text(&pool, purchase).await, "draft");
    assert_eq!(purchase_stock_movement_count(&pool, purchase).await, 0);
    assert_eq!(purchase_journal_entry_count(&pool, purchase).await, 0);
    let payment_count: i64 = sqlx::query_scalar("SELECT count(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(payment_count, 0);

    // Exact max lengths (120 / 500) succeed.
    let (status, _) = complete_purchase_json(
        &router,
        &cookie,
        purchase,
        json!({
            "payments": [{
                "payment_method_id": method,
                "amount": "50.00",
                "reference_number": "r".repeat(120),
                "note": "n".repeat(500)
            }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn purchase_reads_preserve_tenders_and_on_account_for_baseline_purchases_without_payment_rows(
    pool: PgPool,
) {
    use organox::ledger::{
        self, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation,
        NewJournalEntry, NewJournalLine, PURCHASES_COST_ACCOUNT_ID,
    };

    let (actor, password) = seed_user(&pool, "legacy_purch", Role::Owner).await;
    let supplier = seed_supplier(&pool, "Baseline Supplier").await;
    let (_wallet_id, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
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
    let supplier_account: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM suppliers WHERE id = $1")
            .bind(supplier)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Simulate a baseline completed purchase with ledger cash_leg + AP settlement
    // and NO operational `payments` / `payment_tenders` rows.
    let purchase_id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO purchases (id, supplier_id, supplier_name, status, doc_number, total, created_by, completed_by, completed_at)
         VALUES ($1, $2, 'Baseline Supplier', 'completed', nextval('public.purchases_doc_number_seq'), 120.00, $3, $3, now())",
    )
    .bind(purchase_id)
    .bind(supplier)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();

    let charge_line =
        NewJournalLine::credit(supplier_account, JournalLineKind::Charge, dec!(120.00));
    let charge_id = charge_line.id;
    let cash_line = NewJournalLine::credit(wallet_account, JournalLineKind::CashLeg, dec!(120.00))
        .with_payment_method(Some(method));
    let payment_line =
        NewJournalLine::debit(supplier_account, JournalLineKind::Payment, dec!(120.00))
            .with_counterpart(cash_line.id);
    let payment_line_id = payment_line.id;

    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::PurchaseCompletion,
            source: JournalEntrySource::Purchase(purchase_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: None,
            created_by: actor,
            lines: vec![
                NewJournalLine::debit(
                    PURCHASES_COST_ACCOUNT_ID,
                    JournalLineKind::PurchasesLeg,
                    dec!(120.00),
                ),
                charge_line,
                cash_line,
                payment_line,
            ],
        },
    )
    .await
    .unwrap();
    ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: payment_line_id,
            target_line_id: charge_id,
            amount: dec!(120.00),
        }],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let router = app(pool);
    let cookie = login_cookie(&router, "legacy_purch", &password).await;

    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/purchases/{purchase_id}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let detail = json_body(res).await;
    assert!(detail["payment_id"].is_null());
    assert!(detail["payment_doc_number"].is_null());
    assert_eq!(detail["on_account"], "0.00");
    let tenders = detail["payments"].as_array().unwrap();
    assert_eq!(tenders.len(), 1);
    assert_eq!(tenders[0]["payment_method_id"], method.to_string());
    assert_eq!(tenders[0]["amount"], "120.00");
    assert!(tenders[0]["reference_number"].is_null());
    assert!(tenders[0]["note"].is_null());

    let list_res = router
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/purchases?status=completed")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_res.status(), StatusCode::OK);
    let list = json_body(list_res).await;
    let entry = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == purchase_id.to_string())
        .expect("baseline purchase in list");
    assert_eq!(entry["on_account"], "0.00");
    assert_eq!(entry["payments"].as_array().unwrap().len(), 1);
    assert_eq!(entry["payments"][0]["amount"], "120.00");
}
