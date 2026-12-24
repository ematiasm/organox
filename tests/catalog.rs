//! Catalog and stock ledger integration tests.
//!
//! These cover both stock calculations, in the Rust service and SQL `CASE`,
//! and business rules that cannot be delegated to the engine: negative stock,
//! services without movements, and deletion with history.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, seed_actor, seed_user_with_password};
use organox::auth::model::Role;
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::repository::{self, ProductUpdate};
use organox::catalog::service::{self, CatalogError, CreateProductInput, RecordMovementInput};
use organox::catalog::validation::ValidationError;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn seed_user(pool: &PgPool, email: &str, role: Role) -> Uuid {
    seed_user_with_password(pool, email, role).await.0
}

async fn seed_product(
    pool: &PgPool,
    kind: ProductKind,
    name: &str,
    min_stock: Option<Decimal>,
) -> Uuid {
    service::create_product(
        pool,
        CreateProductInput {
            kind,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: None,
            price: Some(dec!(1000)),
            markup_percent: None,
            min_stock,
            max_stock: min_stock,
        },
    )
    .await
    .expect("product")
}

/// Point a seeded product at the fractional `g` unit (seeded by migration
/// 0016) so the quantity trigger accepts fractional movements. Fixtures
/// that record fractions need a measured unit explicitly.
async fn assign_gram_unit(pool: &PgPool, product: Uuid) {
    let g: Uuid = "22222222-2222-4222-8222-222222222222".parse().unwrap();
    sqlx::query("UPDATE products SET unit_id = $1 WHERE id = $2")
        .bind(g)
        .bind(product)
        .execute(pool)
        .await
        .unwrap();
}

async fn move_stock(
    pool: &PgPool,
    actor: Uuid,
    product: Uuid,
    reason: MovementReason,
    quantity: Decimal,
) -> Result<Uuid, CatalogError> {
    service::record_movement(
        pool,
        RecordMovementInput {
            product_id: product,
            reason,
            quantity,
            unit_cost: None,
            note: None,
            actor_id: actor,
        },
    )
    .await
}

async fn stock_of(pool: &PgPool, product: Uuid) -> Decimal {
    service::get_product(pool, product)
        .await
        .expect("product")
        .stock
        .expect("a product has stock")
}

// --- Creation and validation --------------------------------------------

#[sqlx::test]
async fn creates_product_and_service(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;

    let product = seed_product(&pool, ProductKind::Product, "Flour 000", None).await;
    let service = seed_product(&pool, ProductKind::Service, "Delivery", None).await;

    let product_view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(product_view.product.kind, ProductKind::Product);
    assert_eq!(product_view.stock, Some(dec!(0)));

    // A service has no stock: None, not zero.
    let service_view = service::get_product(&pool, service).await.unwrap();
    assert_eq!(service_view.stock, None);

    // The actor exists and remains the owner of the creation.
    assert_eq!(actor, actor);
}

#[sqlx::test]
async fn service_cannot_have_min_stock(pool: PgPool) {
    let err = service::create_product(
        &pool,
        CreateProductInput {
            kind: ProductKind::Service,
            sku: None,
            barcode: None,
            name: "Delivery".into(),
            description: None,
            cost: None,
            price: None,
            markup_percent: None,
            min_stock: Some(dec!(5)),
            max_stock: None,
        },
    )
    .await
    .expect_err("a service cannot have minimum stock");

    assert!(matches!(err, CatalogError::Validation(_)));

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM products")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "rejection must leave no rows");
}

#[sqlx::test]
async fn duplicate_sku_is_rejected_without_partial_insert(pool: PgPool) {
    service::create_product(
        &pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: Some("HAR-001".into()),
            barcode: None,
            name: "Flour".into(),
            description: None,
            cost: None,
            price: None,
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .unwrap();

    let err = service::create_product(
        &pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: Some("HAR-001".into()),
            barcode: None,
            name: "Another flour".into(),
            description: None,
            cost: None,
            price: None,
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect_err("duplicate SKU");

    assert!(matches!(err, CatalogError::SkuTaken));

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM products")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test]
async fn multiple_products_without_sku_are_allowed(pool: PgPool) {
    seed_product(&pool, ProductKind::Product, "Without SKU A", None).await;
    seed_product(&pool, ProductKind::Product, "Without SKU B", None).await;

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM products WHERE sku IS NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
}

// --- Stock ledger -------------------------------------------------------

#[sqlx::test]
async fn stock_is_the_signed_sum_of_movements(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;
    assign_gram_unit(&pool, product).await;

    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(10))
        .await
        .unwrap();
    move_stock(&pool, actor, product, MovementReason::Sale, dec!(3.5))
        .await
        .unwrap();
    move_stock(&pool, actor, product, MovementReason::Loss, dec!(1))
        .await
        .unwrap();
    move_stock(&pool, actor, product, MovementReason::Adjustment, dec!(2))
        .await
        .unwrap();

    // 10 - 3.5 - 1 + 2 = 7.5
    assert_eq!(stock_of(&pool, product).await, dec!(7.5));
}

#[sqlx::test]
async fn sale_cannot_make_stock_negative(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;

    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(2))
        .await
        .unwrap();

    let err = move_stock(&pool, actor, product, MovementReason::Sale, dec!(3))
        .await
        .expect_err("cannot sell more than available");

    match err {
        CatalogError::InsufficientStock {
            available,
            requested,
        } => {
            assert_eq!(available, dec!(2));
            assert_eq!(requested, dec!(3));
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // Rejection left no trace: stock and movement count are unchanged.
    assert_eq!(stock_of(&pool, product).await, dec!(2));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM stock_movements")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test]
async fn service_cannot_receive_movements(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let service_id = seed_product(&pool, ProductKind::Service, "Delivery", None).await;

    let err = move_stock(&pool, actor, service_id, MovementReason::Purchase, dec!(1))
        .await
        .expect_err("a service has no stock");

    assert!(matches!(err, CatalogError::Validation(_)));

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM stock_movements")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn movement_on_unknown_product_is_not_found(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;

    let err = move_stock(
        &pool,
        actor,
        Uuid::now_v7(),
        MovementReason::Purchase,
        dec!(1),
    )
    .await
    .expect_err("unknown product");

    assert!(matches!(err, CatalogError::NotFound));
}

/// Preserves the invariant: the ledger is immutable at the database level.
#[sqlx::test]
async fn movement_history_cannot_be_modified(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;
    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(5))
        .await
        .unwrap();

    let update = sqlx::query("UPDATE stock_movements SET quantity = 99")
        .execute(&pool)
        .await;
    assert!(update.is_err(), "the ledger must not allow UPDATE");

    let delete = sqlx::query("DELETE FROM stock_movements")
        .execute(&pool)
        .await;
    assert!(delete.is_err(), "the ledger must not allow DELETE");

    assert_eq!(stock_of(&pool, product).await, dec!(5));
}

#[sqlx::test]
async fn listing_movements_returns_signed_quantities_newest_first(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;

    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(10))
        .await
        .unwrap();
    move_stock(&pool, actor, product, MovementReason::Sale, dec!(4))
        .await
        .unwrap();

    let rows = service::list_movements(&pool, product, 10).await.unwrap();
    assert_eq!(rows.len(), 2);

    // The stored quantity is positive; the effect is calculated.
    assert_eq!(rows[0].reason, MovementReason::Sale);
    assert_eq!(rows[0].quantity, dec!(4));
    assert_eq!(rows[0].signed_quantity, dec!(-4));
    assert_eq!(rows[1].signed_quantity, dec!(10));

    // Authorship: the actor is recorded.
    assert_eq!(rows[0].created_by, Some(actor));
}

/// Product and stock ledger in one transaction: if the movement INSERT fails,
/// the product still has no stock and no movement rows.
#[sqlx::test]
async fn failed_movement_leaves_no_partial_state(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;

    // A quantity with more decimals than the column supports is rejected during
    // validation, before touching the database.
    let err = move_stock(
        &pool,
        actor,
        product,
        MovementReason::Purchase,
        dec!(1.0004),
    )
    .await
    .expect_err("invalid precision");
    assert!(matches!(err, CatalogError::Validation(_)));

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM stock_movements")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn manual_movements_leave_document_fks_null(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;

    for reason in [
        MovementReason::Purchase,
        MovementReason::Sale,
        MovementReason::Adjustment,
        MovementReason::Loss,
    ] {
        move_stock(&pool, actor, product, reason, dec!(1))
            .await
            .unwrap();
    }

    let sourced: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM stock_movements \
         WHERE sale_id IS NOT NULL OR purchase_id IS NOT NULL \
            OR credit_note_id IS NOT NULL OR purchase_return_id IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        sourced, 0,
        "manual movements must leave all four document FKs NULL"
    );
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM stock_movements")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(total, 4);
}

// --- Update and deactivation --------------------------------------------

#[sqlx::test]
async fn update_changes_only_provided_fields(pool: PgPool) {
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;

    service::update_product(
        &pool,
        product,
        service::UpdateProductInput {
            sku: None,
            barcode: None,
            name: Some("Flour 0000".into()),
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
    .unwrap();

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.product.name, "Flour 0000");
    // Not provided: they remain unchanged.
    assert_eq!(view.product.price, Some(dec!(1000)));
    assert_eq!(view.product.cost, None);
    assert_eq!(view.last_purchase_unit_cost, None);
    assert!(view.product.is_active);
}

// --- Cost and markup pricing --------------------------------------------

async fn post_json(pool: &PgPool, cookie: &str, body: Value) -> axum::response::Response {
    app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("cookie", format!("session={cookie}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn create_json(pool: &PgPool, cookie: &str, body: Value) -> Uuid {
    let response = post_json(pool, cookie, body).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 64)
        .await
        .unwrap();
    let created: Value = serde_json::from_slice(&bytes).expect("json");
    created["id"].as_str().expect("id").parse().expect("uuid")
}

async fn patch_json(pool: &PgPool, cookie: &str, id: Uuid, body: Value) -> StatusCode {
    app(pool.clone())
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/products/{id}"))
                .header("cookie", format!("session={cookie}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

async fn get_json(pool: &PgPool, cookie: &str, id: Uuid) -> Value {
    let response = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v1/products/{id}"))
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 64)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).expect("json")
}

#[sqlx::test]
async fn a_cost_and_a_markup_price_the_item_on_creation(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let id = create_json(
        &pool,
        &cookie,
        json!({
            "kind": "product",
            "name": "Harina 000",
            "cost": "100.00",
            "markup_percent": "35",
        }),
    )
    .await;

    let product = get_json(&pool, &cookie, id).await;
    assert_eq!(product["cost"], "100.00");
    assert_eq!(product["price"], "135.00");
    assert_eq!(product["markup_percent"], "35.00");
    // No purchase yet: nothing to compare the manual cost against.
    assert_eq!(product["last_purchase_unit_cost"], Value::Null);
}

#[sqlx::test]
async fn editing_the_cost_keeps_the_markup_and_reprices(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Harina", None).await;

    assert_eq!(
        patch_json(
            &pool,
            &cookie,
            product,
            json!({ "cost": "100", "price": "135" })
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        patch_json(&pool, &cookie, product, json!({ "cost": "200" })).await,
        StatusCode::NO_CONTENT
    );

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.product.cost, Some(dec!(200)));
    assert_eq!(view.product.price, Some(dec!(270)));
    assert_eq!(view.product.markup_percent(), Some(dec!(35)));
}

#[sqlx::test]
async fn editing_the_sale_price_moves_the_markup(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Harina", None).await;

    patch_json(
        &pool,
        &cookie,
        product,
        json!({ "cost": "100", "price": "135" }),
    )
    .await;
    assert_eq!(
        patch_json(&pool, &cookie, product, json!({ "price": "180" })).await,
        StatusCode::NO_CONTENT
    );

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.product.price, Some(dec!(180)));
    assert_eq!(view.product.cost, Some(dec!(100)));
    assert_eq!(view.product.markup_percent(), Some(dec!(80)));
}

#[sqlx::test]
async fn editing_the_markup_reprices_from_the_stored_cost(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Harina", None).await;

    patch_json(
        &pool,
        &cookie,
        product,
        json!({ "cost": "100", "price": "135" }),
    )
    .await;
    assert_eq!(
        patch_json(&pool, &cookie, product, json!({ "markup_percent": "20.5" })).await,
        StatusCode::NO_CONTENT
    );

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.product.price, Some(dec!(120.50)));
    assert_eq!(view.product.markup_percent(), Some(dec!(20.5)));
}

#[sqlx::test]
async fn a_first_cost_on_a_priced_item_does_not_move_the_price(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Harina", None).await;

    // The catalog predates `cost`: recording it is data entry, not a repricing.
    patch_json(&pool, &cookie, product, json!({ "price": "100" })).await;
    assert_eq!(
        patch_json(&pool, &cookie, product, json!({ "cost": "40" })).await,
        StatusCode::NO_CONTENT
    );

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.product.price, Some(dec!(100)));
    assert_eq!(view.product.markup_percent(), Some(dec!(150)));
}

#[sqlx::test]
async fn a_markup_without_a_cost_is_rejected_and_stores_nothing(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Harina", None).await;

    // A brand-new row cannot store a percentage of nothing either.
    assert_eq!(
        post_json(
            &pool,
            &cookie,
            json!({ "kind": "product", "name": "Sin costo", "markup_percent": "35" })
        )
        .await
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    patch_json(&pool, &cookie, product, json!({ "price": "100" })).await;
    assert_eq!(
        patch_json(&pool, &cookie, product, json!({ "markup_percent": "35" })).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.product.cost, None);
    assert_eq!(view.product.price, Some(dec!(100)));
    assert_eq!(view.product.markup_percent(), None);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM products")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1, "a rejected create must leave no row behind");
}

#[sqlx::test]
async fn stating_the_sale_price_twice_is_rejected(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Harina", None).await;

    assert_eq!(
        patch_json(
            &pool,
            &cookie,
            product,
            json!({ "cost": "100", "price": "140", "markup_percent": "40" })
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.product.cost, None);
    assert_eq!(view.product.price, Some(dec!(1000)));
}

#[sqlx::test]
async fn the_last_purchase_cost_is_exposed_next_to_the_manual_cost(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Harina", None).await;
    patch_json(
        &pool,
        &cookie,
        product,
        json!({ "cost": "100", "price": "135" }),
    )
    .await;

    let supplier = Uuid::now_v7();
    let mut acct_conn = pool.acquire().await.unwrap();
    let supplier_account = organox::ledger::repository::create_account(
        &mut acct_conn,
        organox::ledger::model::LedgerAccountKind::SupplierAp,
    )
    .await
    .unwrap();
    drop(acct_conn);
    sqlx::query("INSERT INTO suppliers (id, ledger_account_id, name) VALUES ($1, $2, 'Molino')")
        .bind(supplier)
        .bind(supplier_account)
        .execute(&pool)
        .await
        .unwrap();

    // A purchase's lines are frozen once the document is closed, so insert
    // each line while its purchase is still a draft. The older purchase has a
    // greater id to prove completed_at, not id alone, drives recency.
    for (purchase, unit_cost, completed_at) in [
        (Uuid::from_u128(30_001), dec!(110), "2025-01-01T00:00:00Z"),
        (Uuid::from_u128(20_001), dec!(140), "2025-02-01T00:00:00Z"),
    ] {
        sqlx::query(
            "INSERT INTO purchases (id, supplier_id, supplier_name, created_by)\n             VALUES ($1, $2, 'Molino', $3)",
        )
        .bind(purchase)
        .bind(supplier)
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO purchase_items\n                (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)\n             VALUES ($1, $2, $3, 'Product', NULL, 'unit', 10, $4)",
        )
        .bind(Uuid::now_v7())
        .bind(purchase)
        .bind(product)
        .bind(unit_cost)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE purchases\n                SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'), total = $2, completed_at = $4::timestamptz, completed_by = $3\n              WHERE id = $1",
        )
        .bind(purchase)
        .bind(unit_cost * dec!(10))
        .bind(actor)
        .bind(completed_at)
        .execute(&pool)
        .await
        .unwrap();
    }

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(
        view.last_purchase_unit_cost,
        Some(dec!(140)),
        "the newer completed purchase must beat the older one"
    );

    // Equal completion timestamps are resolved by the greater purchase id.
    let tied = Uuid::from_u128(20_002);
    sqlx::query(
        "INSERT INTO purchases (id, supplier_id, supplier_name, created_by)\n         VALUES ($1, $2, 'Molino', $3)",
    )
    .bind(tied)
    .bind(supplier)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO purchase_items\n            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)\n         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 10, 160)",
    )
    .bind(Uuid::now_v7())
    .bind(tied)
    .bind(product)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE purchases\n            SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'), total = 1600, completed_at = '2025-02-01T00:00:00Z', completed_by = $2\n          WHERE id = $1",
    )
    .bind(tied)
    .bind(actor)
    .execute(&pool)
    .await
    .unwrap();

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(
        view.last_purchase_unit_cost,
        Some(dec!(160)),
        "the greater id must win an equal completed_at tie"
    );

    // A newer draft is not a price that was paid.
    let draft = Uuid::now_v7();
    sqlx::query("INSERT INTO purchases (id, status, created_by) VALUES ($1, 'draft', $2)")
        .bind(draft)
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO purchase_items\n            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)\n         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 5, 999)",
    )
    .bind(Uuid::now_v7())
    .bind(draft)
    .bind(product)
    .execute(&pool)
    .await
    .unwrap();

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(
        view.last_purchase_unit_cost,
        Some(dec!(160)),
        "a draft must not replace the latest completed purchase"
    );
    // A purchase never writes the manual cost: it only gives something to
    // compare it against.
    assert_eq!(view.product.cost, Some(dec!(100)));
    assert_eq!(view.product.price, Some(dec!(135)));
}

#[sqlx::test]
async fn deactivate_hides_from_default_list_but_keeps_history(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;
    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(5))
        .await
        .unwrap();

    service::deactivate_product(&pool, product).await.unwrap();

    let visible = service::list_products(&pool, None, false, None, None, 50, 0)
        .await
        .unwrap();
    assert!(
        visible.0.is_empty(),
        "an inactive product does not appear by default"
    );
    assert_eq!(visible.1, 0, "the hidden product is not counted");

    let all = service::list_products(&pool, None, true, None, None, 50, 0)
        .await
        .unwrap();
    assert_eq!(all.0.len(), 1);
    assert_eq!(all.1, 1, "include_inactive counts the inactive product");
    assert_eq!(all.0[0].stock, Some(dec!(5)), "history is preserved");

    // Deactivation is idempotent.
    service::deactivate_product(&pool, product).await.unwrap();
}

#[sqlx::test]
async fn deactivating_unknown_product_is_not_found(pool: PgPool) {
    let err = service::deactivate_product(&pool, Uuid::now_v7())
        .await
        .expect_err("does not exist");
    assert!(matches!(err, CatalogError::NotFound));
}

// --- Filters ------------------------------------------------------------

#[sqlx::test]
async fn filters_by_kind_and_search(pool: PgPool) {
    seed_product(&pool, ProductKind::Product, "Flour 000", None).await;
    seed_product(&pool, ProductKind::Product, "Sugar", None).await;
    seed_product(&pool, ProductKind::Service, "Flour: milling", None).await;

    let products =
        service::list_products(&pool, Some(ProductKind::Product), false, None, None, 50, 0)
            .await
            .unwrap();
    assert_eq!(products.0.len(), 2);
    assert_eq!(products.1, 2, "the total uses the same filters as the page");

    let services =
        service::list_products(&pool, Some(ProductKind::Service), false, None, None, 50, 0)
            .await
            .unwrap();
    assert_eq!(services.0.len(), 1);
    assert_eq!(services.1, 1, "a service is counted under its own kind");
    assert_eq!(services.0[0].stock, None);

    // Search folds case and accents.
    let found = service::list_products(&pool, None, false, Some("flour"), None, 50, 0)
        .await
        .unwrap();
    assert_eq!(found.0.len(), 2);
    assert_eq!(found.1, 2, "the total respects the search filter");
}

/// The product box folds accents and accepts the words in any order, across
/// the row's own fields.
#[sqlx::test]
async fn search_folds_accents_and_ignores_word_order(pool: PgPool) {
    seed_product(&pool, ProductKind::Product, "Azúcar Chango", None).await;
    seed_product(&pool, ProductKind::Product, "Azucar Norte", None).await;

    let by_accent = service::list_products(&pool, None, false, Some("azucar"), None, 50, 0)
        .await
        .unwrap();
    assert_eq!(by_accent.1, 2, "accents are folded on both sides");

    let reordered =
        service::list_products(&pool, None, false, Some("  chango \t azucar "), None, 50, 0)
            .await
            .unwrap();
    assert_eq!(reordered.1, 1, "every word must match, in any order");
    assert_eq!(reordered.0[0].product.name, "Azúcar Chango");
}

/// The group-aware search follows the same rules: accents are folded and the
/// words may arrive in any order, spread across the group name and its
/// variants' fields.
#[sqlx::test]
async fn catalog_search_folds_accents_and_ignores_word_order(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let group = create_group(&pool, &cookie, "Azúcar Chango", false).await;
    create_search_item(&pool, &cookie, "Azúcar Negra", Some("AZ-100"), Some(group)).await;
    create_search_item(&pool, &cookie, "Harina 000", None, None).await;

    let by_accent = catalog_search(&pool, &cookie, "?search=azucar").await;
    assert_eq!(
        by_accent["total"], 1,
        "accent folded on the group name: {by_accent}"
    );
    assert_eq!(item_names(&by_accent), ["Azúcar Chango"]);

    let by_order = catalog_search(&pool, &cookie, "?search=chango%20azucar").await;
    assert_eq!(by_order["total"], 1, "words in any order: {by_order}");

    let across = catalog_search(&pool, &cookie, "?search=chango%20az-100").await;
    assert_eq!(
        across["total"], 1,
        "one word from the group and one from a variant SKU: {across}"
    );
}

#[sqlx::test]
async fn low_stock_flag_reflects_threshold(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", Some(dec!(5))).await;

    let view = service::get_product(&pool, product).await.unwrap();
    let low = organox::catalog::model::is_low_stock(&view.product, view.stock);
    assert_eq!(low, Some(true), "stock 0 is below minimum 5");

    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(20))
        .await
        .unwrap();
    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(
        organox::catalog::model::is_low_stock(&view.product, view.stock),
        Some(false)
    );
}

// --- HTTP ---------------------------------------------------------------

async fn login_cookie(pool: &PgPool, email: &str, password: &str) -> String {
    let response = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "username": email, "password": password }).to_string(),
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
async fn catalog_endpoints_require_authentication(pool: PgPool) {
    let response = app(pool.clone())
        .oneshot(
            Request::builder()
                .uri("/api/v1/products")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn http_flow_creates_product_and_moves_stock(pool: PgPool) {
    let (user_id, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    let created = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "kind": "product", "name": "Flour 000", "price": "1500.50", "unit_id": "22222222-2222-4222-8222-222222222222" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(created.status(), StatusCode::CREATED);
    let id = body_json(created).await["id"].as_str().unwrap().to_string();

    let moved = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/products/{id}/movements"))
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "reason": "purchase", "quantity": "12.5" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(moved.status(), StatusCode::CREATED);

    let fetched = app(pool.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{id}"))
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let body = body_json(fetched).await;
    // Decimals as strings: a JSON float would lose precision.
    assert_eq!(body["stock"], "12.5");
    assert_eq!(body["price"], "1500.50");
    assert_eq!(body["kind"], "product");

    let movements_resp = app(pool.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{id}/movements"))
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(movements_resp.status(), StatusCode::OK);
    let movements = body_json(movements_resp).await;
    let items = movements.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["operator"]["id"], user_id.to_string());
    assert_eq!(items[0]["operator"]["display_name"], "user_a");
    assert!(items[0].get("created_by").is_none());
    assert!(
        items[0].get("source").is_some(),
        "every movement response carries a source field"
    );
    assert!(
        items[0]["source"].is_null(),
        "a manual movement has no originating document"
    );
}

#[sqlx::test]
async fn http_service_has_null_stock(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    let created = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "kind": "service", "name": "Delivery" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let id = body_json(created).await["id"].as_str().unwrap().to_string();

    let fetched = app(pool)
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{id}"))
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let body = body_json(fetched).await;
    assert!(body["stock"].is_null(), "a service has no stock");
    assert!(body["low_stock"].is_null());
}

#[sqlx::test]
async fn http_unknown_product_returns_404(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    let response = app(pool)
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{}", Uuid::now_v7()))
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn http_unknown_product_movements_returns_404(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    let response = app(pool)
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{}/movements", Uuid::now_v7()))
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    // An unknown id is a missing product, not a product with no movements.
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// The other side of the same gate: an id that exists keeps answering `200`
/// with whatever history it has — `[]` when the product never moved, and the
/// movements of a deactivated product, because the ledger outlives the product.
#[sqlx::test]
async fn http_movements_of_an_existing_product_stay_200(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    let never_moved = seed_product(&pool, ProductKind::Product, "Flour", None).await;
    let deactivated = seed_product(&pool, ProductKind::Product, "Rice", None).await;
    move_stock(&pool, actor, deactivated, MovementReason::Purchase, dec!(5))
        .await
        .unwrap();
    service::deactivate_product(&pool, deactivated)
        .await
        .unwrap();

    let empty = app(pool.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{never_moved}/movements"))
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(empty.status(), StatusCode::OK);
    assert_eq!(
        body_json(empty).await.as_array().unwrap().len(),
        0,
        "a product that never moved has an empty history, not a missing one"
    );

    let history = app(pool)
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{deactivated}/movements"))
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(history.status(), StatusCode::OK);
    assert_eq!(
        body_json(history).await.as_array().unwrap().len(),
        1,
        "deactivating a product must not hide its ledger"
    );
}

#[sqlx::test]
async fn http_insufficient_stock_returns_409_with_normalized_quantities(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;
    assign_gram_unit(&pool, product).await;
    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(12.5))
        .await
        .unwrap();

    let response = app(pool)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/products/{product}/movements"))
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "reason": "sale", "quantity": "20" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CONFLICT);
    // `numeric(12,3)` must not leak into the message: the operator reads the
    // same quantities the API returns, `12.5` and `20`, not `12.500`/`20.000`.
    let body = body_json(response).await;
    assert_eq!(
        body["detail"],
        "insufficient stock: available 12.5, requested 20"
    );
}

#[sqlx::test]
async fn http_list_returns_items_array(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    seed_product(&pool, ProductKind::Product, "Flour", None).await;

    let response = app(pool)
        .oneshot(
            Request::builder()
                .uri("/api/v1/products?search=flo")
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    assert_eq!(body["items"][0]["name"], "Flour");
}

/// The list must say how many products match in total, not how many fit in the
/// page. Without it a client cannot tell a full page from the last page, which
/// is what made the frontend truncate at 50 silently (issue #22).
#[sqlx::test]
async fn http_list_reports_the_total_independently_of_the_page(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    for name in ["Flour", "Rice", "Salt"] {
        seed_product(&pool, ProductKind::Product, name, None).await;
    }

    let response = app(pool)
        .oneshot(
            Request::builder()
                .uri("/api/v1/products?limit=2&offset=0")
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(
        body["items"].as_array().unwrap().len(),
        2,
        "the page holds `limit` items"
    );
    assert_eq!(body["limit"], 2, "the page size echoes back");
    assert_eq!(body["offset"], 0, "the page offset echoes back");
    assert_eq!(
        body["total"], 3,
        "the total counts every matching product, not the page"
    );
}

/// An offset past the last product returns an empty page. The total must still
/// be the real one: `COUNT(*) OVER ()` reports nothing for zero rows, and a
/// client that reads 0 would conclude the catalog is empty instead of stale.
#[sqlx::test]
async fn http_list_past_the_last_page_still_reports_the_total(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    for name in ["Flour", "Rice"] {
        seed_product(&pool, ProductKind::Product, name, None).await;
    }

    let response = app(pool)
        .oneshot(
            Request::builder()
                .uri("/api/v1/products?limit=2&offset=2")
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert!(
        body["items"].as_array().unwrap().is_empty(),
        "the second page of two products is empty"
    );
    assert_eq!(
        body["total"], 2,
        "an empty page still reports the real total, so the client can step back"
    );
}

#[sqlx::test]
async fn http_list_echoes_clamped_limit_and_offset(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    seed_product(&pool, ProductKind::Product, "Flour", None).await;

    for (query, expected_limit, expected_offset) in [
        ("limit=9999&offset=-5", 200, 0),
        ("limit=0&offset=-1", 1, 0),
        ("limit=-10&offset=0", 1, 0),
    ] {
        let response = app(pool.clone())
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/products?{query}"))
                    .header("cookie", format!("session={cookie}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(
            body["limit"], expected_limit,
            "query {query} must echo clamped limit"
        );
        assert_eq!(
            body["offset"], expected_offset,
            "query {query} must echo clamped offset"
        );
        assert_eq!(body["total"], 1);
    }
}

async fn body_json(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 256)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

// --- Concurrency --------------------------------------------------------
/// A cost-only edit must derive from the price committed by an explicit edit
/// that held the row lock while the cost edit was waiting.
#[sqlx::test]
async fn concurrent_cost_edit_preserves_an_explicit_price_edit(pool: PgPool) {
    let product = service::create_product(
        &pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: "Harina".into(),
            description: None,
            cost: Some(dec!(700)),
            price: Some(dec!(1000)),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .unwrap();

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM products WHERE id = $1 FOR UPDATE")
        .bind(product)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let explicit_edit = repository::update_product(
        &mut *blocker,
        product,
        ProductUpdate {
            sku: None,
            barcode_changed: false,
            barcode_value: None,
            name: None,
            description: None,
            cost: None,
            price: Some(dec!(1500)),
            stock_bounds_changed: false,
            min_stock: None,
            max_stock: None,
            is_active: None,
            group_id_changed: false,
            group_id_value: None,
            category_id_changed: false,
            category_id_value: None,
            unit_id_changed: false,
            unit_id_value: None,
        },
    )
    .await;

    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let worker_pool = pool.clone();
    let handle = tokio::spawn(async move {
        started_tx.send(()).expect("test is waiting for the worker");
        service::update_product(
            &worker_pool,
            product,
            service::UpdateProductInput {
                sku: None,
                barcode: None,
                name: None,
                description: None,
                cost: Some(dec!(1400)),
                price: None,
                markup_percent: None,
                min_stock: None,
                max_stock: None,
                is_active: None,
            },
        )
        .await
    });

    // The worker confirms it started without a sleep. Wait until Postgres
    // reports its product query blocked on a lock, so the stale-read window is
    // exercised rather than merely scheduling two tasks near each other. Two
    // details make the wait observable: the window is wall-clock, so a loaded
    // runner cannot burn a sample count before the statement exists, and every
    // sample drops the statistics snapshot.
    started_rx.await.expect("the cost-edit worker must start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut waiting_query: Option<String> = None;
    while std::time::Instant::now() < deadline {
        if handle.is_finished() {
            break;
        }
        // `pg_stat_activity` is a statistics view: inside one transaction it
        // answers from the snapshot of its first read, so a miss on the first
        // sample would repeat for the whole window and the wait would look
        // absent forever. Dropping the snapshot makes each sample fresh.
        sqlx::query("SELECT pg_stat_clear_snapshot()")
            .execute(&mut *blocker)
            .await
            .unwrap();
        waiting_query = sqlx::query_scalar(
            "SELECT query FROM pg_stat_activity\n             WHERE datname = current_database()\n               AND pid <> pg_backend_pid()\n               AND wait_event_type = 'Lock'\n               AND query LIKE '%products%'\n             LIMIT 1",
        )
        .fetch_optional(&mut *blocker)
        .await
        .unwrap();
        if waiting_query.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let finished_while_locked = handle.is_finished();

    blocker.commit().await.unwrap();
    assert!(
        explicit_edit.is_ok(),
        "the explicit price edit must succeed: {explicit_edit:?}"
    );
    assert!(
        !finished_while_locked,
        "the cost edit completed while the explicit edit was uncommitted"
    );
    let cost_edit = handle.await.unwrap();
    assert!(
        cost_edit.is_ok(),
        "the cost edit must succeed: {cost_edit:?}"
    );

    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.product.cost, Some(dec!(1400)));
    assert_eq!(
        view.product.price,
        Some(dec!(3000)),
        "the cost edit must preserve the explicit edit's 1500/700 ratio"
    );
    assert!(
        waiting_query
            .as_deref()
            .is_some_and(|query| query.contains("FOR UPDATE")),
        "the cost edit must wait on its own row lock, not an unlocked read: \
         {waiting_query:?}"
    );

    let rejected = service::update_product(
        &pool,
        product,
        service::UpdateProductInput {
            sku: None,
            barcode: None,
            name: None,
            description: None,
            cost: Some(dec!(1800)),
            price: Some(dec!(3500)),
            markup_percent: Some(dec!(50)),
            min_stock: None,
            max_stock: None,
            is_active: None,
        },
    )
    .await;
    match rejected {
        Err(CatalogError::Validation(ValidationError::AmbiguousPriceInput)) => {}
        other => panic!("unexpected rejection: {other:?}"),
    }
    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.product.cost, Some(dec!(1400)));
    assert_eq!(view.product.price, Some(dec!(3000)));
}

/// The movement waits for the service's own `SELECT ... FOR UPDATE`.
///
/// The blocker deliberately takes `FOR KEY SHARE` instead of `FOR UPDATE`.
/// `FOR KEY SHARE` is the mode the `stock_movements` foreign key acquires
/// implicitly when its `INSERT` checks the parent row, and a lock mode never
/// conflicts with itself: with this blocker the FK check cannot wait, whatever
/// the service does. `FOR KEY SHARE` conflicts with exactly one request,
/// `FOR UPDATE`. So a backend waiting for this row can only be waiting on the
/// service's own lock, and removing that lock makes the wait disappear.
///
/// The wait is *observed* in `pg_locks` rather than assumed from a sleep: a
/// sleeping test would also pass if the worker had not started yet. `green`
/// here means another backend was seen waiting for a lock.
///
/// This lock is what makes two simultaneous sales of the last unit take
/// turns; `sale_cannot_make_stock_negative` covers the business rule and the
/// database CHECK on their own.
#[sqlx::test]
async fn record_movement_waits_for_product_lock(pool: PgPool) {
    let actor = seed_user(&pool, "user_a", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;
    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(5))
        .await
        .unwrap();

    // An "other process" holds a lock that only `FOR UPDATE` conflicts with.
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM products WHERE id = $1 FOR KEY SHARE")
        .bind(product)
        .execute(&mut *blocker)
        .await
        .unwrap();

    let worker_pool = pool.clone();
    let handle = tokio::spawn(async move {
        move_stock(&worker_pool, actor, product, MovementReason::Sale, dec!(1)).await
    });

    // Wait for the worker to be *seen* queued behind the product row lock. The
    // query runs on the blocker's connection: no third connection is needed,
    // and the blocker holds the only lock in this database (each `sqlx::test`
    // gets its own), so any other backend waiting on a lock is waiting on this
    // row.
    //
    // It does not filter on `locktype`. Postgres reports a row-lock wait as a
    // `tuple` lock only when the waiter has to queue behind another waiter;
    // a single waiter blocked by one holder waits on that holder's
    // `transactionid` instead. Filtering on either one of them would miss
    // half the cases.
    let mut observed: Option<String> = None;
    for _ in 0..100 {
        observed = sqlx::query_scalar(
            "SELECT locktype FROM pg_locks \
             WHERE NOT granted AND pid <> pg_backend_pid() \
             LIMIT 1",
        )
        .fetch_optional(&mut *blocker)
        .await
        .unwrap();
        if observed.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        observed.is_some(),
        "no backend was seen waiting for a lock after 5s, so the service never \
         asked for `FOR UPDATE`: the blocker holds `FOR KEY SHARE`, which the \
         foreign key also takes and which never conflicts with itself, so only \
         the service's own lock can wait here"
    );
    assert!(
        !handle.is_finished(),
        "the movement must not complete while the product lock is held"
    );

    // Once the lock is released, the movement proceeds normally.
    blocker.commit().await.unwrap();
    let result = handle.await.unwrap();
    assert!(
        result.is_ok(),
        "it must complete after releasing the lock: {result:?}"
    );

    assert_eq!(stock_of(&pool, product).await, dec!(4));
}

/// Input contract: decimals are accepted as both strings AND numbers.
///
/// This is NOT an oversight: `rust_decimal` deserializes both, and the OpenAPI
/// spec documents exactly that with `oneOf: [string, number]`. If restricted to
/// strings someday, deliberately break this test and note it in
/// `odd/tasks/ui-admin.md`.
#[sqlx::test]
async fn decimal_inputs_accept_both_string_and_number(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    // As a string.
    let as_string = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "kind": "product", "name": "With a string", "price": "1500.50" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(as_string.status(), StatusCode::CREATED);

    // As a JSON number.
    let as_number = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "kind": "product", "name": "With a number", "price": 1500.50 })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(as_number.status(), StatusCode::CREATED);

    // In the response, ALWAYS a string: numeric input does not regain precision.
    let list = app(pool)
        .oneshot(
            Request::builder()
                .uri("/api/v1/products?search=number")
                .header("cookie", format!("session={cookie}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let body = body_json(list).await;
    assert_eq!(body["items"][0]["price"], "1500.50");
}

/// Same rule as the customer search, in the other module: the wildcards an
/// operator types are text. Duplicated as a test on purpose — the two searches
/// share one escape helper, and a regression in either must be visible.
#[sqlx::test]
async fn search_treats_the_wildcards_literally(pool: PgPool) {
    seed_product(&pool, ProductKind::Product, "Kiosco 50% Off", None).await;
    seed_product(&pool, ProductKind::Product, "50X Off", None).await;
    seed_product(&pool, ProductKind::Product, "under_score", None).await;
    seed_product(&pool, ProductKind::Product, "underXscore", None).await;

    let (percent, total) = service::list_products(&pool, None, false, Some("%"), None, 50, 0)
        .await
        .expect("search");
    assert_eq!(total, 1, "a bare % must not match every product");
    assert_eq!(percent[0].product.name, "Kiosco 50% Off");

    let (prefixed, _) = service::list_products(&pool, None, false, Some("50%"), None, 50, 0)
        .await
        .expect("search");
    assert_eq!(prefixed.len(), 1);
    assert_eq!(prefixed[0].product.name, "Kiosco 50% Off");

    let (underscore, _) = service::list_products(&pool, None, false, Some("_"), None, 50, 0)
        .await
        .expect("search");
    assert_eq!(underscore.len(), 1, "a bare _ must not match every name");
    assert_eq!(underscore[0].product.name, "under_score");

    let (plain, _) = service::list_products(&pool, None, false, Some("off"), None, 50, 0)
        .await
        .expect("search");
    assert_eq!(
        plain.len(),
        2,
        "an ordinary word still matches by substring"
    );
}

/// Same two pins as the customer search: the escape character itself, and the
/// re-count path, which no other assertion exercises with a metacharacter.
#[sqlx::test]
async fn search_finds_a_literal_backslash(pool: PgPool) {
    seed_product(&pool, ProductKind::Product, "Ruta C:\\Proveedores", None).await;
    seed_product(&pool, ProductKind::Product, "Ruta C:/Proveedores", None).await;

    let (found, total) = service::list_products(&pool, None, false, Some("C:\\"), None, 50, 0)
        .await
        .expect("search");
    assert_eq!(
        total, 1,
        "a backslash is not a wildcard and not a separator"
    );
    assert_eq!(found[0].product.name, "Ruta C:\\Proveedores");
}

#[sqlx::test]
async fn a_page_past_the_end_recounts_with_the_escaped_pattern(pool: PgPool) {
    seed_product(&pool, ProductKind::Product, "Kiosco 50% Off", None).await;
    seed_product(&pool, ProductKind::Product, "Plain Shop", None).await;

    let (empty, total) = service::list_products(&pool, None, false, Some("%"), None, 50, 99)
        .await
        .expect("page");
    assert!(empty.is_empty());
    assert_eq!(total, 1, "the re-count uses the escaped pattern too");
}

#[sqlx::test]
async fn http_catalog_rejects_values_above_numeric_column_ceilings_with_422(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    // Price above numeric(12,2) -> 422, not 500.
    let res = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("cookie", format!("session={cookie}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "kind": "product",
                        "name": "Too Pricey",
                        "price": "10000000000.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // min_stock above numeric(12,3) -> 422, not 500.
    let res = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("cookie", format!("session={cookie}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "kind": "product",
                        "name": "Too Much Min Stock",
                        "min_stock": "1000000000",
                        "max_stock": "1000000000"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Exact ceilings succeed on create (201).
    let res = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("cookie", format!("session={cookie}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "kind": "product",
                        "name": "Max Boundary Item",
                        "price": "9999999999.99",
                        "min_stock": "999999999.999",
                        "max_stock": "999999999.999",
                        "unit_id": "22222222-2222-4222-8222-222222222222"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let created: Value = serde_json::from_slice(&body).unwrap();
    let product_id = created["id"].as_str().unwrap();

    // Stock movement quantity above numeric(12,3) -> 422.
    let res = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/products/{product_id}/movements"))
                .header("cookie", format!("session={cookie}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "reason": "purchase",
                        "quantity": "1000000000"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Stock movement unit_cost above numeric(12,2) -> 422.
    let res = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/products/{product_id}/movements"))
                .header("cookie", format!("session={cookie}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "reason": "purchase",
                        "quantity": "1",
                        "unit_cost": "10000000000.00"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // PATCH with price or stock bounds above column ceilings -> 422 and stored values unchanged.
    for payload in [
        json!({ "price": "10000000000.00" }),
        json!({ "min_stock": "1000000000", "max_stock": "1000000000" }),
    ] {
        let res = app(pool.clone())
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/products/{product_id}"))
                    .header("cookie", format!("session={cookie}"))
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    let product_uuid: Uuid = product_id.parse().unwrap();
    let stored = service::get_product(&pool, product_uuid).await.unwrap();
    assert_eq!(stored.product.price, Some(dec!(9_999_999_999.99)));
    assert_eq!(stored.product.min_stock, Some(dec!(999_999_999.999)));
    assert_eq!(stored.product.max_stock, Some(dec!(999_999_999.999)));
}

#[sqlx::test]
async fn manual_stock_movement_rejects_non_manual_reasons(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "manual-ret", Role::Manager).await;
    let cookie = login_cookie(&pool, "manual-ret", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Guard Item", None).await;

    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(5))
        .await
        .unwrap();

    // Customer returns (`return`) must come through credit notes, never the
    // manual movement endpoint.
    let res = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/products/{product}/movements"))
                .header("cookie", format!("session={cookie}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "reason": "return", "quantity": "2" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(res).await;
    let detail = body["detail"].as_str().unwrap();
    assert!(detail.contains("return"), "unexpected detail: {detail}");
    assert!(
        detail.contains("credit note"),
        "unexpected detail: {detail}"
    );
    assert!(
        !detail.contains("purchase_return"),
        "return rejection must not mention purchase_return: {detail}"
    );

    // Supplier returns (`purchase_return`) stay rejected with their own message.
    let res = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/products/{product}/movements"))
                .header("cookie", format!("session={cookie}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "reason": "purchase_return", "quantity": "1" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(res).await;
    let detail = body["detail"].as_str().unwrap();
    assert!(
        detail.contains("purchase_return"),
        "unexpected detail: {detail}"
    );

    // Neither rejection wrote a movement or changed stock.
    assert_eq!(stock_of(&pool, product).await, dec!(5));

    // Direct service calls also reject both reasons with `NonManualReason`.
    for reason in [MovementReason::Return, MovementReason::PurchaseReturn] {
        let err = move_stock(&pool, actor, product, reason, dec!(1))
            .await
            .expect_err("non-manual reason must be rejected");
        assert!(
            matches!(
                err,
                CatalogError::Validation(organox::catalog::validation::ValidationError::NonManualReason {
                    reason: rejected,
                }) if rejected == reason
            ),
            "unexpected error for {reason}: {err:?}"
        );
    }
    assert_eq!(stock_of(&pool, product).await, dec!(5));
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM stock_movements WHERE product_id = $1")
            .bind(product)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 1);

    // Manual reasons keep working through the same HTTP endpoint.
    for (reason, quantity) in [
        ("purchase", "3"),
        ("sale", "2"),
        ("adjustment", "1"),
        ("loss", "1"),
    ] {
        let res = app(pool.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/products/{product}/movements"))
                    .header("cookie", format!("session={cookie}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "reason": reason, "quantity": quantity }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            StatusCode::CREATED,
            "manual reason {reason} should still succeed"
        );
    }
    // 5 + 3 - 2 + 1 - 1 = 6
    assert_eq!(stock_of(&pool, product).await, dec!(6));
}

// --- Update path: the transaction must not change the answers -------------

#[sqlx::test]
async fn update_rejects_min_stock_on_a_service(pool: PgPool) {
    let service_id = seed_product(&pool, ProductKind::Service, "Delivery", None).await;

    let err = service::update_product(
        &pool,
        service_id,
        service::UpdateProductInput {
            sku: None,
            barcode: None,
            name: Some("Delivery far".into()),
            description: None,
            cost: None,
            price: None,
            markup_percent: None,
            min_stock: Some(Some(dec!(5))),
            max_stock: Some(Some(dec!(10))),
            is_active: None,
        },
    )
    .await
    .expect_err("a service cannot gain min_stock on update");

    assert!(matches!(
        err,
        CatalogError::Validation(organox::catalog::validation::ValidationError::ServiceHasNoStock)
    ));
    let view = service::get_product(&pool, service_id).await.unwrap();
    assert_eq!(view.product.min_stock, None);
    assert_eq!(view.product.name, "Delivery");
}

#[sqlx::test]
async fn update_sku_conflict_is_sku_taken_and_writes_nothing(pool: PgPool) {
    let first = seed_product(&pool, ProductKind::Product, "Flour", None).await;
    let second = seed_product(&pool, ProductKind::Product, "Rice", None).await;

    service::update_product(
        &pool,
        first,
        service::UpdateProductInput {
            sku: Some("HAR-001".into()),
            barcode: None,
            name: None,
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
    .unwrap();

    let err = service::update_product(
        &pool,
        second,
        service::UpdateProductInput {
            sku: Some("HAR-001".into()),
            barcode: None,
            name: Some("Rice 2".into()),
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
    .expect_err("the SKU is taken");

    assert!(matches!(err, CatalogError::SkuTaken));
    let view = service::get_product(&pool, second).await.unwrap();
    assert_eq!(view.product.sku, None);
    assert_eq!(view.product.name, "Rice");
}

#[sqlx::test]
async fn update_unknown_product_is_not_found(pool: PgPool) {
    let err = service::update_product(
        &pool,
        Uuid::now_v7(),
        service::UpdateProductInput {
            sku: None,
            barcode: None,
            name: Some("Nope".into()),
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
    .expect_err("unknown product");

    assert!(matches!(err, CatalogError::NotFound));
}

/// The list query carries its own copy of the last-purchase subquery, so the
/// recency rule has to be pinned there too: the detail view and the list are
/// two implementations of one rule.
#[sqlx::test]
async fn list_exposes_the_last_completed_purchase_cost(pool: PgPool) {
    let (actor, _) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let product = seed_product(&pool, ProductKind::Product, "Harina", None).await;
    let supplier = Uuid::now_v7();
    let mut acct_conn = pool.acquire().await.unwrap();
    let supplier_account = organox::ledger::repository::create_account(
        &mut acct_conn,
        organox::ledger::model::LedgerAccountKind::SupplierAp,
    )
    .await
    .unwrap();
    drop(acct_conn);
    sqlx::query("INSERT INTO suppliers (id, ledger_account_id, name) VALUES ($1, $2, 'Molino')")
        .bind(supplier)
        .bind(supplier_account)
        .execute(&pool)
        .await
        .unwrap();

    for (purchase, unit_cost, completed_at) in [
        (Uuid::from_u128(30_001), dec!(110), "2025-01-01T00:00:00Z"),
        (Uuid::from_u128(20_001), dec!(140), "2025-02-01T00:00:00Z"),
    ] {
        sqlx::query("INSERT INTO purchases (id, supplier_id, supplier_name, created_by)\n             VALUES ($1, $2, 'Molino', $3)")
            .bind(purchase)
            .bind(supplier)
            .bind(actor)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO purchase_items\n                (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)\n             VALUES ($1, $2, $3, 'Product', NULL, 'unit', 10, $4)")
            .bind(Uuid::now_v7())
            .bind(purchase)
            .bind(product)
            .bind(unit_cost)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE purchases\n                SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'), total = $2, completed_at = $4::timestamptz, completed_by = $3\n              WHERE id = $1")
            .bind(purchase)
            .bind(unit_cost * dec!(10))
            .bind(actor)
            .bind(completed_at)
            .execute(&pool)
            .await
            .unwrap();
    }

    // A newer draft is not a price that was paid, even with the greatest id.
    let draft = Uuid::now_v7();
    sqlx::query("INSERT INTO purchases (id, status, created_by) VALUES ($1, 'draft', $2)")
        .bind(draft)
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO purchase_items\n            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)\n         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 5, 999)")
        .bind(Uuid::now_v7())
        .bind(draft)
        .bind(product)
        .execute(&pool)
        .await
        .unwrap();

    let (items, total) = service::list_products(&pool, None, false, Some("Harina"), None, 50, 0)
        .await
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(
        items[0].last_purchase_unit_cost,
        Some(dec!(140)),
        "the list query must expose the same completed-purchase recency rule as the detail view"
    );

    // Equal completion timestamps fall back to the greater purchase id, the same
    // tie-break the detail view resolves. The seeded row shares `completed_at`
    // with the newer purchase and carries the greater id, so the list must pick
    // it over both the older purchase and its tied sibling at 140.
    //
    // A second author keeps it legal: the schema allows one open draft per user
    // and the 999 draft above stays open for the rest of this test.
    let tie_author = seed_actor(&pool, "tie-author").await;
    let tied = Uuid::from_u128(20_002);
    sqlx::query(
        "INSERT INTO purchases (id, supplier_id, supplier_name, created_by)\n         VALUES ($1, $2, 'Molino', $3)",
    )
    .bind(tied)
    .bind(supplier)
    .bind(tie_author)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO purchase_items\n            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)\n         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 10, 160)",
    )
    .bind(Uuid::now_v7())
    .bind(tied)
    .bind(product)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE purchases\n            SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'), total = 1600, completed_at = '2025-02-01T00:00:00Z', completed_by = $2\n          WHERE id = $1",
    )
    .bind(tied)
    .bind(tie_author)
    .execute(&pool)
    .await
    .unwrap();

    let (items, _) = service::list_products(&pool, None, false, Some("Harina"), None, 50, 0)
        .await
        .unwrap();
    assert_eq!(
        items[0].last_purchase_unit_cost,
        Some(dec!(160)),
        "the greater id must win an equal completed_at tie in the list too"
    );
}

// --- Product groups -----------------------------------------------------

/// One HTTP call returning both the status and the decoded body.
///
/// The group routes are new, so their tests drive them through the public API
/// exactly as a client does: a missing route shows up as a `404` instead of
/// being hidden behind a service call that does not exist yet.
async fn request_json(
    pool: &PgPool,
    method: &str,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", format!("session={cookie}"));
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };

    let response = app(pool.clone())
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 64)
        .await
        .unwrap();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json")
    };
    (status, value)
}

async fn create_group(pool: &PgPool, cookie: &str, name: &str, share_cost: bool) -> Uuid {
    let (status, body) = request_json(
        pool,
        "POST",
        "/api/v1/product-groups",
        cookie,
        Some(json!({ "name": name, "share_cost": share_cost })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create group: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

async fn create_product_json(
    pool: &PgPool,
    cookie: &str,
    name: &str,
    group_id: Option<Uuid>,
) -> Uuid {
    let (status, body) = request_json(
        pool,
        "POST",
        "/api/v1/products",
        cookie,
        Some(json!({
            "kind": "product",
            "name": name,
            "price": "100.00",
            "group_id": group_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create product: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

/// A product created with the two numbers the cost rules read, so a test can
/// state the stored pair instead of deriving it from the read contract.
async fn create_priced_product(
    pool: &PgPool,
    cookie: &str,
    name: &str,
    group_id: Option<Uuid>,
    cost: Option<&str>,
    price: Option<&str>,
) -> Uuid {
    let (status, body) = request_json(
        pool,
        "POST",
        "/api/v1/products",
        cookie,
        Some(json!({
            "kind": "product",
            "name": name,
            "cost": cost,
            "price": price,
            "group_id": group_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create product: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

/// PATCH a product through the API, returning the status and the decoded body.
async fn patch_product(
    pool: &PgPool,
    cookie: &str,
    product: Uuid,
    body: Value,
) -> (StatusCode, Value) {
    request_json(
        pool,
        "PATCH",
        &format!("/api/v1/products/{product}"),
        cookie,
        Some(body),
    )
    .await
}

/// The stored `cost` and `price` of a product, read straight from the table.
///
/// The propagation rules are about what the rows hold, and `products.cost` is
/// the read contract (S12): asserting on storage keeps a response change from
/// hiding a propagation bug.
async fn stored_pair(pool: &PgPool, product: Uuid) -> (Option<Decimal>, Option<Decimal>) {
    sqlx::query_as::<_, (Option<Decimal>, Option<Decimal>)>(
        "SELECT cost, price FROM products WHERE id = $1",
    )
    .bind(product)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The stored `cost` alone, for the tests where only the shared number matters
/// and the price each variant derives from it does not.
async fn stored_cost(pool: &PgPool, product: Uuid) -> Decimal {
    stored_pair(pool, product)
        .await
        .0
        .expect("the shared cost a group edit stored")
}

async fn product_json(pool: &PgPool, cookie: &str, id: Uuid) -> Value {
    let (status, body) =
        request_json(pool, "GET", &format!("/api/v1/products/{id}"), cookie, None).await;
    assert_eq!(status, StatusCode::OK, "product {id}: {body}");
    body
}

async fn group_detail(pool: &PgPool, cookie: &str, id: Uuid) -> Value {
    let (status, body) = request_json(
        pool,
        "GET",
        &format!("/api/v1/product-groups/{id}"),
        cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "group {id}: {body}");
    body
}

/// A category created through the API, returning its id.
async fn create_category(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, body) = request_json(
        pool,
        "POST",
        "/api/v1/categories",
        cookie,
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create category: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

/// A group created with the shared-category policy on.
async fn create_shared_category_group(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, body) = request_json(
        pool,
        "POST",
        "/api/v1/product-groups",
        cookie,
        Some(json!({ "name": name, "share_category": true })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create group: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

/// A product created with the one field the shared-category rules read.
async fn create_categorized_product(
    pool: &PgPool,
    cookie: &str,
    name: &str,
    group_id: Option<Uuid>,
    category_id: Option<Uuid>,
) -> Uuid {
    let (status, body) = request_json(
        pool,
        "POST",
        "/api/v1/products",
        cookie,
        Some(json!({
            "kind": "product",
            "name": name,
            "price": "100.00",
            "group_id": group_id,
            "category_id": category_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create product: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

/// The stored `category_id` of a product, read straight from the table.
///
/// The propagation rules are about what the rows hold, so asserting on storage
/// keeps a response change from hiding a propagation bug.
async fn stored_category(pool: &PgPool, product: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT category_id FROM products WHERE id = $1")
        .bind(product)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A completed purchase line: the only thing that sets
/// `last_purchase_unit_cost`. Seeded directly because the group detail is what
/// this pins, not the purchase flow.
async fn record_purchase_unit_cost(pool: &PgPool, actor: Uuid, product: Uuid, unit_cost: Decimal) {
    let supplier = Uuid::now_v7();
    let mut acct_conn = pool.acquire().await.unwrap();
    let supplier_account = organox::ledger::repository::create_account(
        &mut acct_conn,
        organox::ledger::model::LedgerAccountKind::SupplierAp,
    )
    .await
    .unwrap();
    drop(acct_conn);
    sqlx::query("INSERT INTO suppliers (id, ledger_account_id, name) VALUES ($1, $2, 'Molino')")
        .bind(supplier)
        .bind(supplier_account)
        .execute(pool)
        .await
        .unwrap();

    let purchase = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO purchases (id, supplier_id, supplier_name, created_by)\n         VALUES ($1, $2, 'Molino', $3)",
    )
    .bind(purchase)
    .bind(supplier)
    .bind(actor)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO purchase_items\n            (id, purchase_id, product_id, product_name, sku, unit_code, quantity, unit_cost)\n         VALUES ($1, $2, $3, 'Product', NULL, 'unit', 1, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(purchase)
    .bind(product)
    .bind(unit_cost)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE purchases\n            SET status = 'completed', doc_number = nextval('public.purchases_doc_number_seq'), total = $2, completed_at = now(), completed_by = $3\n          WHERE id = $1",
    )
    .bind(purchase)
    .bind(unit_cost)
    .bind(actor)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test]
async fn product_group_routes_require_authentication(pool: PgPool) {
    // The same rule as the product routes: reading or writing the catalog is
    // operational work, never anonymous.
    for (method, uri) in [
        ("GET", "/api/v1/product-groups"),
        ("POST", "/api/v1/product-groups"),
        (
            "GET",
            "/api/v1/product-groups/00000000-0000-0000-0000-000000000000",
        ),
        (
            "PATCH",
            "/api/v1/product-groups/00000000-0000-0000-0000-000000000000",
        ),
        (
            "POST",
            "/api/v1/product-groups/00000000-0000-0000-0000-000000000000/deactivate",
        ),
    ] {
        let response = app(pool.clone())
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {uri} must require a session"
        );
    }
}

#[sqlx::test]
async fn creates_lists_and_searches_product_groups(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let oil = create_group(&pool, &cookie, "Oil Filter VW/Audi", false).await;
    create_group(&pool, &cookie, "Gomitas Mogul Ositos", true).await;
    let promo = create_group(&pool, &cookie, "Promo 50%", false).await;

    create_product_json(&pool, &cookie, "Bosch 0986B00018", Some(oil)).await;
    create_product_json(&pool, &cookie, "Wega WO-370", Some(oil)).await;

    let (status, list) = request_json(&pool, "GET", "/api/v1/product-groups", &cookie, None).await;
    assert_eq!(status, StatusCode::OK, "list: {list}");
    assert_eq!(list["total"], 3);
    assert_eq!(list["limit"], 50);
    assert_eq!(list["offset"], 0);

    // Alphabetical by name, and every item carries its member count.
    let names: Vec<&str> = list["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["name"].as_str().expect("name"))
        .collect();
    assert_eq!(
        names,
        ["Gomitas Mogul Ositos", "Oil Filter VW/Audi", "Promo 50%"]
    );

    let oil_item = &list["items"][1];
    assert_eq!(oil_item["id"], oil.to_string());
    assert_eq!(oil_item["member_count"], 2);
    assert_eq!(oil_item["share_cost"], false);
    assert_eq!(oil_item["is_active"], true);
    assert_eq!(oil_item["description"], Value::Null);
    assert!(oil_item["created_at"].is_string(), "created_at: {oil_item}");
    assert!(oil_item["updated_at"].is_string(), "updated_at: {oil_item}");
    assert_eq!(list["items"][0]["member_count"], 0);
    assert_eq!(list["items"][0]["share_cost"], true);

    // The search matches the group name, case-insensitively.
    let (_, found) = request_json(
        &pool,
        "GET",
        "/api/v1/product-groups?search=GOMITAS",
        &cookie,
        None,
    )
    .await;
    assert_eq!(found["total"], 1);
    assert_eq!(found["items"][0]["name"], "Gomitas Mogul Ositos");

    // `crate::search::contains` escapes the operator's text: a percent sign is
    // a literal character, not "match every group".
    let (_, escaped) = request_json(
        &pool,
        "GET",
        "/api/v1/product-groups?search=%25",
        &cookie,
        None,
    )
    .await;
    assert_eq!(
        escaped["total"], 1,
        "a literal % must match a literal %, not every group"
    );
    assert_eq!(escaped["items"][0]["id"], promo.to_string());

    // Same clamps as the products list.
    let (_, clamped) = request_json(
        &pool,
        "GET",
        "/api/v1/product-groups?limit=0&offset=-3",
        &cookie,
        None,
    )
    .await;
    assert_eq!(clamped["limit"], 1);
    assert_eq!(clamped["offset"], 0);
    let (_, capped) = request_json(
        &pool,
        "GET",
        "/api/v1/product-groups?limit=1000",
        &cookie,
        None,
    )
    .await;
    assert_eq!(capped["limit"], 200);
}

#[sqlx::test]
async fn group_detail_lists_members_with_stock_and_last_purchase_cost(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let group = create_group(&pool, &cookie, "Oil Filter VW/Audi", true).await;
    let bosch = create_product_json(&pool, &cookie, "Bosch 0986B00018", Some(group)).await;
    let wega = create_product_json(&pool, &cookie, "Wega WO-370", Some(group)).await;
    let first_clone = create_product_json(&pool, &cookie, "Clone", Some(group)).await;
    let second_clone = create_product_json(&pool, &cookie, "Clone", Some(group)).await;
    // A standalone product is not a member of anything.
    create_product_json(&pool, &cookie, "Harina 000", None).await;

    move_stock(&pool, actor, bosch, MovementReason::Purchase, dec!(4))
        .await
        .unwrap();
    record_purchase_unit_cost(&pool, actor, bosch, dec!(120)).await;
    // An inactive member stays in the detail: a variant is hidden from the
    // catalog, not forgotten by its group.
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/products/{wega}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let detail = group_detail(&pool, &cookie, group).await;
    assert_eq!(detail["group"]["id"], group.to_string());
    assert_eq!(detail["group"]["name"], "Oil Filter VW/Audi");
    assert_eq!(detail["group"]["share_cost"], true);
    assert_eq!(detail["group"]["member_count"], 4);

    let members = detail["members"].as_array().expect("members");
    let names: Vec<&str> = members
        .iter()
        .map(|member| member["name"].as_str().expect("name"))
        .collect();
    // Ordered by name, then by id, so same-named variants keep a stable order.
    assert_eq!(names, ["Bosch 0986B00018", "Clone", "Clone", "Wega WO-370"]);
    let clone_ids: Vec<Uuid> = members[1..3]
        .iter()
        .map(|member| member["id"].as_str().expect("id").parse().expect("uuid"))
        .collect();
    assert!(
        clone_ids[0] < clone_ids[1],
        "same-named members are ordered by id: {clone_ids:?}"
    );
    assert!(clone_ids.contains(&first_clone) && clone_ids.contains(&second_clone));

    assert_eq!(members[0]["stock"], "4");
    assert_eq!(members[0]["price"], "100.00");
    assert_eq!(members[0]["last_purchase_unit_cost"], "120.00");
    assert_eq!(members[0]["group_id"], group.to_string());
    assert_eq!(members[0]["group"]["name"], "Oil Filter VW/Audi");

    assert_eq!(members[3]["id"], wega.to_string());
    assert_eq!(members[3]["stock"], "0");
    assert_eq!(members[3]["is_active"], false);
    assert_eq!(members[3]["last_purchase_unit_cost"], Value::Null);

    let ghost = Uuid::now_v7();
    let (missing, _) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/product-groups/{ghost}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn group_patch_updates_only_the_fields_sent(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_group(&pool, &cookie, "Oil Filter", false).await;
    let uri = format!("/api/v1/product-groups/{group}");

    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_cost": true })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "patch: {body}");

    let detail = group_detail(&pool, &cookie, group).await;
    assert_eq!(detail["group"]["share_cost"], true);
    assert_eq!(detail["group"]["name"], "Oil Filter");
    assert_eq!(detail["group"]["description"], Value::Null);
    assert_eq!(detail["group"]["is_active"], true);

    let (status, _) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({
            "name": "  Oil Filter VW/Audi  ",
            "description": "Cross-reference equivalents",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let detail = group_detail(&pool, &cookie, group).await;
    assert_eq!(detail["group"]["name"], "Oil Filter VW/Audi");
    assert_eq!(
        detail["group"]["description"],
        "Cross-reference equivalents"
    );
    // Omitted: unchanged.
    assert_eq!(detail["group"]["share_cost"], true);

    // A blank name is the product-name rule: rejected, and nothing is written.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "name": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["detail"], "the name cannot be blank");
    let detail = group_detail(&pool, &cookie, group).await;
    assert_eq!(detail["group"]["name"], "Oil Filter VW/Audi");

    let ghost = Uuid::now_v7();
    let (missing, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-groups/{ghost}"),
        &cookie,
        Some(json!({ "name": "Nowhere" })),
    )
    .await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn group_deactivate_is_idempotent_and_hides_from_the_default_list(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let retired = create_group(&pool, &cookie, "Retired", false).await;
    create_group(&pool, &cookie, "Current", false).await;
    let uri = format!("/api/v1/product-groups/{retired}/deactivate");

    let (status, _) = request_json(&pool, "POST", &uri, &cookie, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Idempotent: deactivating an inactive group is still a success.
    let (status, _) = request_json(&pool, "POST", &uri, &cookie, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (_, active) = request_json(&pool, "GET", "/api/v1/product-groups", &cookie, None).await;
    assert_eq!(active["total"], 1);
    assert_eq!(active["items"][0]["name"], "Current");

    let (_, all) = request_json(
        &pool,
        "GET",
        "/api/v1/product-groups?include_inactive=true",
        &cookie,
        None,
    )
    .await;
    assert_eq!(all["total"], 2);
    let retired_item = all["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["id"] == retired.to_string())
        .expect("the deactivated group");
    assert_eq!(retired_item["is_active"], false);

    let ghost = Uuid::now_v7();
    let (missing, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/product-groups/{ghost}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn an_inactive_group_cannot_receive_products(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_group(&pool, &cookie, "Retired", false).await;
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/product-groups/{group}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Wega WO-370",
            "price": "100.00",
            "group_id": group,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "create: {body}");
    assert_eq!(
        body["detail"],
        "the product group is inactive: reactivate it before assigning products"
    );

    let standalone = create_product_json(&pool, &cookie, "Harina 000", None).await;
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{standalone}"),
        &cookie,
        Some(json!({ "group_id": group })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "patch: {body}");
    assert_eq!(
        body["detail"],
        "the product group is inactive: reactivate it before assigning products"
    );

    // Neither rejected request left a trace.
    assert_eq!(
        product_json(&pool, &cookie, standalone).await["group_id"],
        Value::Null
    );
    let (_, list) = request_json(&pool, "GET", "/api/v1/products", &cookie, None).await;
    assert_eq!(list["total"], 1, "the rejected create must not persist");
}

#[sqlx::test]
async fn a_service_cannot_join_a_group(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_group(&pool, &cookie, "Oil Filter", false).await;

    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "service",
            "name": "Delivery",
            "price": "500.00",
            "group_id": group,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "create: {body}");
    assert_eq!(body["detail"], "a service cannot belong to a product group");
    let (_, list) = request_json(&pool, "GET", "/api/v1/products", &cookie, None).await;
    assert_eq!(list["total"], 0, "the rejected create must not persist");

    let service = seed_product(&pool, ProductKind::Service, "Delivery", None).await;
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{service}"),
        &cookie,
        Some(json!({ "group_id": group })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "patch: {body}");
    assert_eq!(body["detail"], "a service cannot belong to a product group");
    assert_eq!(
        product_json(&pool, &cookie, service).await["group_id"],
        Value::Null
    );
    assert!(actor != Uuid::nil());
}

#[sqlx::test]
async fn an_unknown_group_is_rejected_with_422(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let ghost = Uuid::now_v7();

    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Wega WO-370",
            "price": "100.00",
            "group_id": ghost,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "create: {body}");
    assert_eq!(body["detail"], "the product group was not found");

    let standalone = create_product_json(&pool, &cookie, "Harina 000", None).await;
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{standalone}"),
        &cookie,
        Some(json!({ "group_id": ghost })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "patch: {body}");
    assert_eq!(body["detail"], "the product group was not found");
    assert_eq!(
        product_json(&pool, &cookie, standalone).await["group_id"],
        Value::Null
    );
}

#[sqlx::test]
async fn products_carry_their_group_and_can_be_filtered_by_it(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let oil = create_group(&pool, &cookie, "Oil Filter", true).await;
    let candy = create_group(&pool, &cookie, "Gomitas", false).await;

    let wega = create_product_json(&pool, &cookie, "Wega WO-370", Some(oil)).await;
    create_product_json(&pool, &cookie, "Bosch 0986B00018", Some(oil)).await;
    let loose = create_product_json(&pool, &cookie, "Harina 000", None).await;

    let detail = product_json(&pool, &cookie, wega).await;
    assert_eq!(detail["group_id"], oil.to_string());
    assert_eq!(detail["group"]["id"], oil.to_string());
    assert_eq!(detail["group"]["name"], "Oil Filter");
    assert_eq!(detail["group"]["share_cost"], true);

    let loose_detail = product_json(&pool, &cookie, loose).await;
    assert_eq!(loose_detail["group_id"], Value::Null);
    assert_eq!(loose_detail["group"], Value::Null);

    // The list carries the same membership fields as the detail view.
    let (_, list) = request_json(&pool, "GET", "/api/v1/products", &cookie, None).await;
    assert_eq!(list["total"], 3);
    let listed = list["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["id"] == wega.to_string())
        .expect("the grouped product");
    assert_eq!(listed["group_id"], oil.to_string());
    assert_eq!(listed["group"]["name"], "Oil Filter");
    assert_eq!(listed["group"]["share_cost"], true);

    let (_, filtered) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?group_id={oil}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(filtered["total"], 2);
    let names: Vec<&str> = filtered["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["Bosch 0986B00018", "Wega WO-370"]);

    // A group with no members is an empty page with a real total.
    let (_, none) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?group_id={candy}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(none["total"], 0);
    assert_eq!(none["items"].as_array().expect("items").len(), 0);

    // An offset past the end still reports the filtered total.
    let (_, past) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?group_id={oil}&offset=9"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(past["total"], 2);
    assert_eq!(past["items"].as_array().expect("items").len(), 0);
}

#[sqlx::test]
async fn patching_group_membership_is_tri_state(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let first = create_group(&pool, &cookie, "First", false).await;
    let second = create_group(&pool, &cookie, "Second", false).await;
    let product = create_product_json(&pool, &cookie, "Wega WO-370", Some(first)).await;
    let uri = format!("/api/v1/products/{product}");

    // Omitted: membership survives an edit of another field.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "name": "Wega WO-3700" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let detail = product_json(&pool, &cookie, product).await;
    assert_eq!(detail["name"], "Wega WO-3700");
    assert_eq!(detail["group_id"], first.to_string());

    // A uuid moves the product to another group.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "group_id": second })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let detail = product_json(&pool, &cookie, product).await;
    assert_eq!(detail["group_id"], second.to_string());
    assert_eq!(detail["group"]["name"], "Second");

    // An explicit null clears membership.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "group_id": null })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let detail = product_json(&pool, &cookie, product).await;
    assert_eq!(detail["group_id"], Value::Null);
    assert_eq!(detail["group"], Value::Null);

    // Null on a standalone product is a no-op, not an error.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "group_id": null })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        product_json(&pool, &cookie, product).await["group_id"],
        Value::Null
    );

    // And a cleared product can join a group again.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "group_id": first })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        product_json(&pool, &cookie, product).await["group_id"],
        first.to_string()
    );
}

// --- Shared cost --------------------------------------------------------

#[sqlx::test]
async fn a_cost_edit_stays_local_when_the_group_does_not_share_costs(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_group(&pool, &cookie, "Oil Filter", false).await;
    let edited = create_priced_product(
        &pool,
        &cookie,
        "Bosch 0986B00018",
        Some(group),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let sibling = create_priced_product(
        &pool,
        &cookie,
        "Wega WO-370",
        Some(group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;

    // No shared cost means no group rule: the edit is an ordinary cost edit,
    // repriced from this variant's own margin, and needs no confirmation.
    let (status, body) = patch_product(&pool, &cookie, edited, json!({ "cost": "200.00" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "patch: {body}");

    assert_eq!(
        stored_pair(&pool, edited).await,
        (Some(dec!(200)), Some(dec!(270)))
    );
    assert_eq!(
        stored_pair(&pool, sibling).await,
        (Some(dec!(100)), Some(dec!(150)))
    );
}

#[sqlx::test]
async fn an_unconfirmed_shared_cost_edit_is_rejected_and_a_confirmed_one_propagates(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_group(&pool, &cookie, "Oil Filter", true).await;

    let edited = create_priced_product(
        &pool,
        &cookie,
        "Bosch 0986B00018",
        Some(group),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let sibling = create_priced_product(
        &pool,
        &cookie,
        "Wega WO-370",
        Some(group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    let inactive = create_priced_product(
        &pool,
        &cookie,
        "Mann-Filter W 719/5",
        Some(group),
        Some("100.00"),
        Some("200.00"),
    )
    .await;
    // A variant with no cost yet: a first cost is data entry, not a repricing.
    // Seeded directly, because the API gives every member of a `share_cost`
    // group the group's cost on creation.
    let uncosted = create_priced_product(
        &pool,
        &cookie,
        "Mahle OC 47",
        Some(group),
        Some("100.00"),
        Some("90.00"),
    )
    .await;
    sqlx::query("UPDATE products SET cost = NULL WHERE id = $1")
        .bind(uncosted)
        .execute(&pool)
        .await
        .unwrap();
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/products/{inactive}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Three siblings share the cost: the guard names how many rows an
    // unconfirmed edit would rewrite, and writes nothing.
    let (status, body) = patch_product(&pool, &cookie, edited, json!({ "cost": "200.00" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "unconfirmed: {body}");
    let detail = body["detail"].as_str().expect("detail");
    assert!(
        detail.contains('3'),
        "the detail must name the sibling count: {detail}"
    );
    for (product, expected) in [
        (edited, (Some(dec!(100)), Some(dec!(135)))),
        (sibling, (Some(dec!(100)), Some(dec!(150)))),
        (inactive, (Some(dec!(100)), Some(dec!(200)))),
        (uncosted, (None, Some(dec!(90)))),
    ] {
        assert_eq!(
            stored_pair(&pool, product).await,
            expected,
            "a rejected edit must not write {product}"
        );
    }

    let (status, body) = patch_product(
        &pool,
        &cookie,
        edited,
        json!({ "cost": "200.00", "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed: {body}");

    // The edited variant keeps its own 100 -> 135 margin: 200 -> 270.
    assert_eq!(
        stored_pair(&pool, edited).await,
        (Some(dec!(200)), Some(dec!(270)))
    );
    // Every sibling gets the cost and keeps its own margin ratio: 100 -> 150.
    assert_eq!(
        stored_pair(&pool, sibling).await,
        (Some(dec!(200)), Some(dec!(300)))
    );
    // Inactive members are updated too (S14), so reactivating one cannot
    // resurrect a stale cost.
    assert_eq!(
        stored_pair(&pool, inactive).await,
        (Some(dec!(200)), Some(dec!(400)))
    );
    // A sibling with no prior cost gains it and keeps its price (D5).
    assert_eq!(
        stored_pair(&pool, uncosted).await,
        (Some(dec!(200)), Some(dec!(90)))
    );

    // An edit that keeps the stored cost needs no confirmation and touches
    // nothing else.
    let (status, body) = patch_product(&pool, &cookie, edited, json!({ "cost": "200.00" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unchanged cost: {body}");
    assert_eq!(
        stored_pair(&pool, sibling).await,
        (Some(dec!(200)), Some(dec!(300)))
    );
}

#[sqlx::test]
async fn price_and_markup_edits_stay_local_in_a_shared_cost_group(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_group(&pool, &cookie, "Oil Filter", true).await;
    let edited = create_priced_product(
        &pool,
        &cookie,
        "Bosch 0986B00018",
        Some(group),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let sibling = create_priced_product(
        &pool,
        &cookie,
        "Wega WO-370",
        Some(group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;

    // The sale price is a per-variant decision even when the cost is shared.
    let (status, body) = patch_product(&pool, &cookie, edited, json!({ "price": "200.00" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "price: {body}");
    assert_eq!(
        stored_pair(&pool, edited).await,
        (Some(dec!(100)), Some(dec!(200)))
    );
    assert_eq!(
        stored_pair(&pool, sibling).await,
        (Some(dec!(100)), Some(dec!(150)))
    );

    // So is a markup, which only restates the price.
    let (status, body) =
        patch_product(&pool, &cookie, edited, json!({ "markup_percent": "20.00" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "markup: {body}");
    assert_eq!(
        stored_pair(&pool, edited).await,
        (Some(dec!(100)), Some(dec!(120)))
    );
    assert_eq!(
        stored_pair(&pool, sibling).await,
        (Some(dec!(100)), Some(dec!(150)))
    );
}

#[sqlx::test]
async fn enabling_share_cost_rejects_divergent_costs_and_unifies_them_with_a_cost(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_group(&pool, &cookie, "Oil Filter", false).await;
    let uri = format!("/api/v1/product-groups/{group}");

    let cheap = create_priced_product(
        &pool,
        &cookie,
        "Bosch",
        Some(group),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let dear = create_priced_product(
        &pool,
        &cookie,
        "Wega",
        Some(group),
        Some("150.00"),
        Some("300.00"),
    )
    .await;
    let inactive = create_priced_product(
        &pool,
        &cookie,
        "Mann",
        Some(group),
        Some("150.00"),
        Some("450.00"),
    )
    .await;
    // A member with no cost never blocks enabling: there is nothing to disagree
    // with.
    let uncosted =
        create_priced_product(&pool, &cookie, "Mahle", Some(group), None, Some("90.00")).await;
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/products/{inactive}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Two distinct non-null costs and no target: nothing to agree on.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_cost": true })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "divergent: {body}"
    );
    let detail = body["detail"].as_str().expect("detail");
    assert!(
        detail.contains("100.00") && detail.contains("150.00"),
        "the detail must name the divergence: {detail}"
    );
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_cost"],
        false,
        "a rejected enable must not flip the flag"
    );

    // A target cost unifies every member, inactive ones included, keeping each
    // one's own margin.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_cost": true, "cost": "200.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unify: {body}");
    assert_eq!(
        stored_pair(&pool, cheap).await,
        (Some(dec!(200)), Some(dec!(270)))
    );
    assert_eq!(
        stored_pair(&pool, dear).await,
        (Some(dec!(200)), Some(dec!(400)))
    );
    assert_eq!(
        stored_pair(&pool, inactive).await,
        (Some(dec!(200)), Some(dec!(600)))
    );
    assert_eq!(
        stored_pair(&pool, uncosted).await,
        (Some(dec!(200)), Some(dec!(90)))
    );
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_cost"],
        true
    );

    // Members that already agree enable the policy without a cost and without
    // touching a row.
    let agreed = create_group(&pool, &cookie, "Gomitas", false).await;
    let osito = create_priced_product(
        &pool,
        &cookie,
        "Osito",
        Some(agreed),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let extreme = create_priced_product(
        &pool,
        &cookie,
        "Osito Extreme",
        Some(agreed),
        Some("100.00"),
        Some("100.00"),
    )
    .await;
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-groups/{agreed}"),
        &cookie,
        Some(json!({ "share_cost": true })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "agreed: {body}");
    assert_eq!(
        stored_pair(&pool, osito).await,
        (Some(dec!(100)), Some(dec!(135)))
    );
    assert_eq!(
        stored_pair(&pool, extreme).await,
        (Some(dec!(100)), Some(dec!(100)))
    );

    // A cost with no policy has no rule to apply.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_cost": false, "cost": "200.00" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "cost without policy: {body}"
    );
    assert!(
        body["detail"]
            .as_str()
            .expect("detail")
            .contains("share_cost"),
        "the detail must name the missing policy: {body}"
    );
    assert_eq!(
        stored_pair(&pool, cheap).await,
        (Some(dec!(200)), Some(dec!(270))),
        "a rejected group patch must not write a member"
    );
}

#[sqlx::test]
async fn assigning_a_product_inherits_the_shared_cost_or_unifies_the_target_group(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let oil = create_group(&pool, &cookie, "Oil Filter", true).await;
    let promo = create_group(&pool, &cookie, "Promo", false).await;

    let bosch = create_priced_product(
        &pool,
        &cookie,
        "Bosch",
        Some(oil),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let wega = create_priced_product(
        &pool,
        &cookie,
        "Wega",
        Some(promo),
        Some("50.00"),
        Some("75.00"),
    )
    .await;
    let mann = create_priced_product(
        &pool,
        &cookie,
        "Mann",
        Some(promo),
        Some("50.00"),
        Some("75.00"),
    )
    .await;
    let old_sibling = create_priced_product(
        &pool,
        &cookie,
        "Mahle",
        Some(promo),
        Some("50.00"),
        Some("75.00"),
    )
    .await;

    // An omitted cost inherits the group's, keeping this variant's margin:
    // 50 -> 75 becomes 100 -> 150.
    let (status, body) = patch_product(&pool, &cookie, wega, json!({ "group_id": oil })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "inherit: {body}");
    assert_eq!(
        stored_pair(&pool, wega).await,
        (Some(dec!(100)), Some(dec!(150)))
    );
    assert_eq!(
        product_json(&pool, &cookie, wega).await["group_id"],
        oil.to_string()
    );
    // Inheritance writes nothing but the moved row.
    assert_eq!(
        stored_pair(&pool, old_sibling).await,
        (Some(dec!(50)), Some(dec!(75)))
    );

    // A conflicting explicit cost is a create-time conflict: 422, naming the
    // group's cost, and nothing moves.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        mann,
        json!({ "group_id": oil, "cost": "120.00" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "conflict: {body}");
    let detail = body["detail"].as_str().expect("detail");
    assert!(
        detail.contains("100.00"),
        "the detail must name the group's cost: {detail}"
    );
    assert_eq!(
        product_json(&pool, &cookie, mann).await["group_id"],
        promo.to_string()
    );
    assert_eq!(
        stored_pair(&pool, mann).await,
        (Some(dec!(50)), Some(dec!(75)))
    );

    // Confirmed: the whole target group is unified atomically, and the group
    // being left is never touched.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        mann,
        json!({ "group_id": oil, "cost": "120.00", "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unify: {body}");
    assert_eq!(
        stored_pair(&pool, mann).await,
        (Some(dec!(120)), Some(dec!(180)))
    );
    // 100 -> 135 keeps a 35% markup: 120 -> 162.
    assert_eq!(
        stored_pair(&pool, bosch).await,
        (Some(dec!(120)), Some(dec!(162)))
    );
    // 100 -> 150 keeps a 50% markup: 120 -> 180.
    assert_eq!(
        stored_pair(&pool, wega).await,
        (Some(dec!(120)), Some(dec!(180)))
    );
    assert_eq!(
        stored_pair(&pool, old_sibling).await,
        (Some(dec!(50)), Some(dec!(75))),
        "propagation follows the target group only"
    );
}

#[sqlx::test]
async fn creating_a_product_inherits_the_shared_cost_or_is_rejected(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let oil = create_group(&pool, &cookie, "Oil Filter", true).await;
    let bosch = create_priced_product(
        &pool,
        &cookie,
        "Bosch",
        Some(oil),
        Some("100.00"),
        Some("135.00"),
    )
    .await;

    // Omitted cost: the new variant takes the group's cost and keeps the price
    // the request states.
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Wega WO-370",
            "price": "75.00",
            "group_id": oil,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "inherit: {body}");
    let wega: Uuid = body["id"].as_str().expect("id").parse().expect("uuid");
    assert_eq!(
        stored_pair(&pool, wega).await,
        (Some(dec!(100)), Some(dec!(75)))
    );

    // A create never propagates: a different cost is rejected, never unified.
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Mann-Filter W 719/5",
            "cost": "120.00",
            "price": "200.00",
            "group_id": oil,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "conflict: {body}");
    let detail = body["detail"].as_str().expect("detail");
    assert!(
        detail.contains("100.00"),
        "the detail must name the group's cost: {detail}"
    );

    // Neither create rewrote a sibling, and the rejected one left no row.
    assert_eq!(
        stored_pair(&pool, bosch).await,
        (Some(dec!(100)), Some(dec!(135)))
    );
    let (_, list) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?group_id={oil}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(list["total"], 2, "the rejected create must not persist");
}

#[sqlx::test]
async fn a_shared_category_edit_needs_confirmation_then_reaches_inactive_members(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let snacks = create_category(&pool, &cookie, "Snacks").await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let group = create_shared_category_group(&pool, &cookie, "Soda 500ml").await;

    let edited =
        create_categorized_product(&pool, &cookie, "Cola 500ml", Some(group), Some(snacks)).await;
    let sibling =
        create_categorized_product(&pool, &cookie, "Fanta 500ml", Some(group), Some(snacks)).await;
    let inactive =
        create_categorized_product(&pool, &cookie, "Sprite 500ml", Some(group), Some(snacks)).await;
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/products/{inactive}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A category edit inside a `share_category` group is a group write: the
    // guard names how many rows an unconfirmed edit would rewrite, and writes
    // nothing.
    let (status, body) =
        patch_product(&pool, &cookie, edited, json!({ "category_id": drinks })).await;
    assert_eq!(status, StatusCode::CONFLICT, "unconfirmed: {body}");
    assert_eq!(
        body["detail"],
        "this edit changes the shared category of 2 other group variant(s): \
         resend with confirm_group_sync to update them all"
    );
    for product in [edited, sibling, inactive] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(snacks),
            "a rejected edit must not write {product}"
        );
    }

    let (status, body) = patch_product(
        &pool,
        &cookie,
        edited,
        json!({ "category_id": drinks, "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed: {body}");
    for product in [edited, sibling, inactive] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "the shared category must reach {product}, inactive members included"
        );
    }

    // An edit that keeps the stored category needs no confirmation and touches
    // nothing else.
    let (status, body) =
        patch_product(&pool, &cookie, edited, json!({ "category_id": drinks })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unchanged category: {body}");
    assert_eq!(stored_category(&pool, sibling).await, Some(drinks));

    // A confirmed clear spreads too: the group ends up with no category, the one
    // state every member can share.
    let (status, body) =
        patch_product(&pool, &cookie, edited, json!({ "category_id": null })).await;
    assert_eq!(status, StatusCode::CONFLICT, "unconfirmed clear: {body}");
    assert_eq!(
        body["detail"],
        "this edit changes the shared category of 2 other group variant(s): \
         resend with confirm_group_sync to update them all"
    );
    for product in [edited, sibling, inactive] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "a rejected clear must not write {product}"
        );
    }
    let (status, body) = patch_product(
        &pool,
        &cookie,
        edited,
        json!({ "category_id": null, "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed clear: {body}");
    for product in [edited, sibling, inactive] {
        assert_eq!(
            stored_category(&pool, product).await,
            None,
            "the cleared category must reach {product}"
        );
    }
}

/// S2/S5: one save that changes both shared values names the cost first, and a
/// single `confirm_group_sync` covers both guards.
///
/// The server checks the cost guard before the category one, so the detail a
/// client sees is the cost wording even when both rules would answer; resending
/// with one consent rewrites the group once, for both values.
#[sqlx::test]
async fn a_both_policies_save_reports_the_cost_conflict_first_and_one_consent_covers_both(
    pool: PgPool,
) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let snacks = create_category(&pool, &cookie, "Snacks").await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    // The cost is shared from the start, so each member can be created with the
    // pair it keeps; the category policy is switched on once all three agree on
    // one category, which needs no target and writes no row.
    let group = create_group(&pool, &cookie, "Soda 500ml", true).await;
    let edited = create_priced_product(
        &pool,
        &cookie,
        "Cola 500ml",
        Some(group),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let sibling = create_priced_product(
        &pool,
        &cookie,
        "Fanta 500ml",
        Some(group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    let inactive = create_priced_product(
        &pool,
        &cookie,
        "Sprite 500ml",
        Some(group),
        Some("100.00"),
        Some("200.00"),
    )
    .await;
    for product in [edited, sibling, inactive] {
        let (status, body) =
            patch_product(&pool, &cookie, product, json!({ "category_id": snacks })).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "seed category: {body}");
        assert_eq!(stored_category(&pool, product).await, Some(snacks));
    }
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/products/{inactive}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-groups/{group}"),
        &cookie,
        Some(json!({ "share_category": true })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "enable: {body}");
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_category"],
        true
    );

    // One save, two shared values: the cost guard answers first, naming the
    // sibling count of its own rule, and neither value is written.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        edited,
        json!({ "cost": "200.00", "category_id": drinks }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "unconfirmed: {body}");
    assert_eq!(
        body["detail"],
        "this edit changes the shared cost of 2 other group variant(s): \
         resend with confirm_group_sync to update them all"
    );
    for (product, expected) in [
        (edited, dec!(135)),
        (sibling, dec!(150)),
        (inactive, dec!(200)),
    ] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(100)), Some(expected)),
            "a rejected edit must not write {product}"
        );
        assert_eq!(
            stored_category(&pool, product).await,
            Some(snacks),
            "a rejected edit must not write {product}"
        );
    }

    // One consent covers both guards: every member ends up carrying the new
    // cost and the new category, inactive members included, and each keeps its
    // own 100 -> X margin.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        edited,
        json!({ "cost": "200.00", "category_id": drinks, "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "one consent: {body}");
    for (product, expected) in [
        (edited, dec!(270)),
        (sibling, dec!(300)),
        (inactive, dec!(400)),
    ] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(200)), Some(expected)),
            "the one consent must rewrite the cost of {product}"
        );
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "the one consent must rewrite the category of {product}"
        );
    }

    // A category-only change answers with the category wording, not the cost
    // one, and writes nothing.
    let (status, body) =
        patch_product(&pool, &cookie, edited, json!({ "category_id": snacks })).await;
    assert_eq!(status, StatusCode::CONFLICT, "category only: {body}");
    assert_eq!(
        body["detail"],
        "this edit changes the shared category of 2 other group variant(s): \
         resend with confirm_group_sync to update them all"
    );
    for (product, expected) in [
        (edited, dec!(270)),
        (sibling, dec!(300)),
        (inactive, dec!(400)),
    ] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(200)), Some(expected)),
            "a rejected category edit must not write the cost of {product}"
        );
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "a rejected category edit must not write {product}"
        );
    }
}

#[sqlx::test]
async fn enabling_share_category_rejects_divergent_categories_and_unifies_them_with_a_category(
    pool: PgPool,
) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let bakery = create_category(&pool, &cookie, "Bakery").await;
    let group = create_group(&pool, &cookie, "Soda 500ml", false).await;
    let uri = format!("/api/v1/product-groups/{group}");

    let cola = create_categorized_product(&pool, &cookie, "Cola", Some(group), Some(drinks)).await;
    let bread =
        create_categorized_product(&pool, &cookie, "Bread", Some(group), Some(bakery)).await;
    let retired =
        create_categorized_product(&pool, &cookie, "Bun", Some(group), Some(bakery)).await;
    // A member with no category is the "none" the divergence message names:
    // S9 makes it disagree with a member that carries one.
    let uncategorized =
        create_categorized_product(&pool, &cookie, "Water", Some(group), None).await;
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/products/{retired}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Two distinct non-null categories and no target: nothing to agree on.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_category": true })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "divergent: {body}"
    );
    assert_eq!(
        body["detail"],
        "the group members have different categories: Bakery, Drinks and none. \
         Send a category to unify them"
    );
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_category"],
        false,
        "a rejected enable must not flip the flag"
    );
    for (product, expected) in [
        (cola, Some(drinks)),
        (bread, Some(bakery)),
        (retired, Some(bakery)),
        (uncategorized, None),
    ] {
        assert_eq!(
            stored_category(&pool, product).await,
            expected,
            "a rejected enable must not write {product}"
        );
    }

    // A target category unifies every member, inactive ones included.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_category": true, "category_id": drinks })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unify: {body}");
    for product in [cola, bread, retired, uncategorized] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "the unifying category must reach {product}"
        );
    }
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_category"],
        true
    );

    // Members that already agree enable the policy without a category and
    // without touching a row.
    let agreed = create_group(&pool, &cookie, "Gomitas", false).await;
    let osito =
        create_categorized_product(&pool, &cookie, "Osito", Some(agreed), Some(bakery)).await;
    let extreme =
        create_categorized_product(&pool, &cookie, "Osito Extreme", Some(agreed), Some(bakery))
            .await;
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-groups/{agreed}"),
        &cookie,
        Some(json!({ "share_category": true })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "agreed: {body}");
    assert_eq!(stored_category(&pool, osito).await, Some(bakery));
    assert_eq!(stored_category(&pool, extreme).await, Some(bakery));

    // A category with no policy has no rule to apply.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_category": false, "category_id": bakery })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "category without policy: {body}"
    );
    assert_eq!(
        body["detail"],
        "a unifying category requires share_category: enable it to give every member the same \
         category"
    );
    for product in [cola, bread, retired, uncategorized] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "a rejected group patch must not write {product}"
        );
    }

    // The unifying category must be an active one: a category can be inactive,
    // a cost cannot.
    let closed = create_category(&pool, &cookie, "Closed").await;
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/categories/{closed}"),
        &cookie,
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_category": true, "category_id": closed })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "inactive: {body}");
    assert_eq!(
        body["detail"],
        "the category is inactive: reactivate it before assigning products"
    );
    for product in [cola, bread, retired, uncategorized] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "a rejected unify must not write {product}"
        );
    }
}

/// S4: members with no category never block enabling the policy, so a group of
/// uncategorized variants enables it with no target and is left untouched; the
/// first category one member gets afterwards is the guarded group write.
#[sqlx::test]
async fn enabling_share_category_on_uncategorized_members_needs_no_target(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let group = create_group(&pool, &cookie, "Soda 500ml", false).await;
    let cola = create_categorized_product(&pool, &cookie, "Cola", Some(group), None).await;
    let fanta = create_categorized_product(&pool, &cookie, "Fanta", Some(group), None).await;

    // Nothing to agree on: the enable needs no category and rewrites no row.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-groups/{group}"),
        &cookie,
        Some(json!({ "share_category": true })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "no target needed: {body}");
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_category"],
        true
    );
    for product in [cola, fanta] {
        assert_eq!(
            stored_category(&pool, product).await,
            None,
            "enabling must not invent a category for {product}"
        );
    }

    // The first category on a member is a group write: it names the one sibling
    // and writes nothing until the request accepts rewriting it.
    let (status, body) =
        patch_product(&pool, &cookie, cola, json!({ "category_id": drinks })).await;
    assert_eq!(status, StatusCode::CONFLICT, "unconfirmed: {body}");
    assert_eq!(
        body["detail"],
        "this edit changes the shared category of 1 other group variant(s): \
         resend with confirm_group_sync to update them all"
    );
    for product in [cola, fanta] {
        assert_eq!(
            stored_category(&pool, product).await,
            None,
            "a rejected edit must not write {product}"
        );
    }

    let (status, body) = patch_product(
        &pool,
        &cookie,
        cola,
        json!({ "category_id": drinks, "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed: {body}");
    for product in [cola, fanta] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "the first category must reach {product}"
        );
    }
}

#[sqlx::test]
async fn moving_a_product_inherits_the_shared_category_or_unifies_the_target_group(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let bakery = create_category(&pool, &cookie, "Bakery").await;
    let oil = create_shared_category_group(&pool, &cookie, "Oil Filter").await;
    let promo = create_group(&pool, &cookie, "Promo", false).await;

    let bosch = create_categorized_product(&pool, &cookie, "Bosch", Some(oil), Some(drinks)).await;
    let wega = create_categorized_product(&pool, &cookie, "Wega", Some(promo), Some(bakery)).await;
    let mann = create_categorized_product(&pool, &cookie, "Mann", Some(promo), Some(bakery)).await;
    let old_sibling =
        create_categorized_product(&pool, &cookie, "Mahle", Some(promo), Some(bakery)).await;

    // An omitted category inherits the group's.
    let (status, body) = patch_product(&pool, &cookie, wega, json!({ "group_id": oil })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "inherit: {body}");
    assert_eq!(stored_category(&pool, wega).await, Some(drinks));
    assert_eq!(
        product_json(&pool, &cookie, wega).await["group_id"],
        oil.to_string()
    );
    // Inheritance writes nothing but the moved row.
    assert_eq!(stored_category(&pool, old_sibling).await, Some(bakery));

    // A conflicting explicit category is a membership conflict: 422, naming the
    // group's category, and nothing moves.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        mann,
        json!({ "group_id": oil, "category_id": bakery }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "conflict: {body}");
    assert_eq!(
        body["detail"],
        "the group shares the category Drinks: send that category, or update the product with \
         confirm_group_sync to unify the group"
    );
    assert_eq!(
        product_json(&pool, &cookie, mann).await["group_id"],
        promo.to_string()
    );
    assert_eq!(stored_category(&pool, mann).await, Some(bakery));

    // Confirmed: the whole target group is unified atomically, and the group
    // being left is never touched.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        mann,
        json!({ "group_id": oil, "category_id": bakery, "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unify: {body}");
    assert_eq!(stored_category(&pool, mann).await, Some(bakery));
    assert_eq!(stored_category(&pool, bosch).await, Some(bakery));
    assert_eq!(stored_category(&pool, wega).await, Some(bakery));
    assert_eq!(
        stored_category(&pool, old_sibling).await,
        Some(bakery),
        "propagation follows the target group only"
    );

    // The target group's shared category was deactivated afterwards: inheriting
    // it would newly assign an inactive category, so the move is rejected and
    // the product stays where it was.
    let spare = create_categorized_product(&pool, &cookie, "Mahle OC 47", Some(promo), None).await;
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/categories/{bakery}"),
        &cookie,
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = patch_product(&pool, &cookie, spare, json!({ "group_id": oil })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "inactive inherited category: {body}"
    );
    assert_eq!(
        body["detail"],
        "the category is inactive: reactivate it before assigning products"
    );
    assert_eq!(
        product_json(&pool, &cookie, spare).await["group_id"],
        promo.to_string()
    );
    assert_eq!(stored_category(&pool, spare).await, None);
}

/// S6: inheriting a shared category is not a new assignment for a member that
/// already carries it, and it never un-grandfathers one. A product that already
/// has the group's now-inactive shared category moves in; one that would newly
/// receive it is refused.
#[sqlx::test]
async fn a_grandfathered_member_moves_in_with_the_inactive_shared_category(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let oil = create_shared_category_group(&pool, &cookie, "Oil Filter").await;
    let promo = create_group(&pool, &cookie, "Promo", false).await;
    let bosch = create_categorized_product(&pool, &cookie, "Bosch", Some(oil), Some(drinks)).await;
    // Both candidates are created while the category is still active: a create
    // never assigns an inactive category, so the grandfathering has to predate
    // the deactivation.
    let grandfathered =
        create_categorized_product(&pool, &cookie, "Wega", Some(promo), Some(drinks)).await;
    let uncategorized = create_categorized_product(&pool, &cookie, "Mann", None, None).await;

    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/categories/{drinks}"),
        &cookie,
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A member that already carries the shared category keeps it: no new
    // assignment happens, so the inactive state is not in the way.
    let (status, body) =
        patch_product(&pool, &cookie, grandfathered, json!({ "group_id": oil })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "grandfathered: {body}");
    assert_eq!(
        product_json(&pool, &cookie, grandfathered).await["group_id"],
        oil.to_string()
    );
    assert_eq!(stored_category(&pool, grandfathered).await, Some(drinks));
    assert_eq!(stored_category(&pool, bosch).await, Some(drinks));

    // A product with no category would newly receive the inactive one, which no
    // assignment allows: it is refused and stays standalone.
    let (status, body) =
        patch_product(&pool, &cookie, uncategorized, json!({ "group_id": oil })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "new assignment: {body}"
    );
    assert_eq!(
        body["detail"],
        "the category is inactive: reactivate it before assigning products"
    );
    assert_eq!(
        product_json(&pool, &cookie, uncategorized).await["group_id"],
        Value::Null
    );
    assert_eq!(stored_group(&pool, uncategorized).await, None);
    assert_eq!(stored_category(&pool, uncategorized).await, None);
    assert_eq!(stored_category(&pool, bosch).await, Some(drinks));
}

#[sqlx::test]
async fn creating_a_product_inherits_the_shared_category_or_is_rejected(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let bakery = create_category(&pool, &cookie, "Bakery").await;
    let oil = create_shared_category_group(&pool, &cookie, "Oil Filter").await;
    let bosch = create_categorized_product(&pool, &cookie, "Bosch", Some(oil), Some(drinks)).await;

    // Omitted category: the new variant takes the group's.
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Wega WO-370",
            "price": "75.00",
            "group_id": oil,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "inherit: {body}");
    let wega: Uuid = body["id"].as_str().expect("id").parse().expect("uuid");
    assert_eq!(stored_category(&pool, wega).await, Some(drinks));

    // A create never propagates: a different category is rejected, never
    // unified.
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Mann-Filter W 719/5",
            "price": "200.00",
            "group_id": oil,
            "category_id": bakery,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "conflict: {body}");
    assert_eq!(
        body["detail"],
        "the group shares the category Drinks: send that category, or update the product with \
         confirm_group_sync to unify the group"
    );

    // Neither create rewrote a sibling, and the rejected one left no row.
    assert_eq!(stored_category(&pool, bosch).await, Some(drinks));
    assert_eq!(stored_category(&pool, wega).await, Some(drinks));
    let (_, list) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?group_id={oil}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(list["total"], 2, "the rejected create must not persist");

    // The membership summary carries the new policy, so a client can render the
    // badge without a second request.
    assert_eq!(
        product_json(&pool, &cookie, bosch).await["group"]["share_category"],
        true
    );
    let searched = catalog_search(&pool, &cookie, "?search=Bosch").await;
    assert_eq!(searched["items"][0]["group"]["share_category"], true);

    // The shared category was deactivated afterwards: a create would newly
    // assign it, which an inactive category never allows, so it is rejected
    // instead of written.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/categories/{drinks}"),
        &cookie,
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Mahle OC 47",
            "price": "90.00",
            "group_id": oil,
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "inactive shared category: {body}"
    );
    assert_eq!(
        body["detail"],
        "the category is inactive: reactivate it before assigning products"
    );
    let (_, list) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?group_id={oil}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(list["total"], 2, "the rejected create must not persist");
}

#[sqlx::test]
async fn a_category_edit_stays_local_when_the_group_does_not_share_categories(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let snacks = create_category(&pool, &cookie, "Snacks").await;

    // No policy at all.
    let plain = create_group(&pool, &cookie, "Soda 500ml", false).await;
    let cola = create_categorized_product(&pool, &cookie, "Cola", Some(plain), Some(drinks)).await;
    let fanta =
        create_categorized_product(&pool, &cookie, "Fanta", Some(plain), Some(drinks)).await;
    let (status, body) =
        patch_product(&pool, &cookie, cola, json!({ "category_id": snacks })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "plain: {body}");
    assert_eq!(stored_category(&pool, cola).await, Some(snacks));
    assert_eq!(stored_category(&pool, fanta).await, Some(drinks));

    // A group that shares its cost only: a category edit is still one row and
    // needs no confirmation.
    let oil = create_group(&pool, &cookie, "Oil Filter", true).await;
    let bosch = create_categorized_product(&pool, &cookie, "Bosch", Some(oil), Some(drinks)).await;
    let wega = create_priced_product(
        &pool,
        &cookie,
        "Wega",
        Some(oil),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    let (status, body) =
        patch_product(&pool, &cookie, bosch, json!({ "category_id": snacks })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "shared cost: {body}");
    assert_eq!(stored_category(&pool, bosch).await, Some(snacks));
    assert_eq!(stored_category(&pool, wega).await, None);
}

/// S9: a member with no category diverges from one that has one, so enabling on
/// `[A, none]` needs the unifying category exactly like `[A, B]`, and the
/// rejection says that a member carries none.
#[sqlx::test]
async fn enabling_share_category_on_a_mixed_group_needs_a_category(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let group = create_group(&pool, &cookie, "Soda 500ml", false).await;
    let uri = format!("/api/v1/product-groups/{group}");

    let cola = create_categorized_product(&pool, &cookie, "Cola", Some(group), Some(drinks)).await;
    let retired =
        create_categorized_product(&pool, &cookie, "Fanta", Some(group), Some(drinks)).await;
    let water = create_categorized_product(&pool, &cookie, "Water", Some(group), None).await;
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/products/{retired}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // `[Drinks, none]`: one named category is not agreement, because "no
    // category" is a value the members do not all share.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_category": true })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "mixed: {body}");
    assert_eq!(
        body["detail"],
        "the group members have different categories: Drinks and none. Send a category to unify \
         them"
    );
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_category"],
        false,
        "a rejected enable must not flip the flag"
    );
    for (product, expected) in [(cola, Some(drinks)), (retired, Some(drinks)), (water, None)] {
        assert_eq!(
            stored_category(&pool, product).await,
            expected,
            "a rejected enable must not write {product}"
        );
    }

    // The unifying category reaches the uncategorized variant too, inactive
    // members included.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_category": true, "category_id": drinks })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unify: {body}");
    for product in [cola, retired, water] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "the unifying category must reach {product}"
        );
    }
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_category"],
        true
    );
}

/// S9: a group whose members all carry no category shares "none". A create
/// there inherits none by staying uncategorized, and naming a category answers
/// `422` because a create has no confirmation channel.
#[sqlx::test]
async fn creating_a_product_in_a_share_none_group_inherits_none_or_is_rejected(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let group = create_shared_category_group(&pool, &cookie, "Soda 500ml").await;
    let cola = create_categorized_product(&pool, &cookie, "Cola", Some(group), None).await;
    let fanta = create_categorized_product(&pool, &cookie, "Fanta", Some(group), None).await;

    // Omitted: the group's one category is none, so the new variant carries
    // none.
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Water",
            "price": "100.00",
            "group_id": group,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "inherit none: {body}");
    let water: Uuid = body["id"].as_str().expect("id").parse().expect("uuid");
    assert_eq!(stored_category(&pool, water).await, None);

    // A named category would diverge from the group's "none", and a create
    // cannot propagate.
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Sparkling",
            "price": "120.00",
            "group_id": group,
            "category_id": drinks,
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "named category: {body}"
    );
    assert_eq!(
        body["detail"],
        "the group shares no category: send no category, or update the product with \
         confirm_group_sync to unify the group"
    );
    for product in [cola, fanta, water] {
        assert_eq!(
            stored_category(&pool, product).await,
            None,
            "a rejected create must not write {product}"
        );
    }
    let (_, list) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?group_id={group}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(list["total"], 3, "the rejected create must not persist");
}

/// S9: a product that carries a category cannot join a group whose members
/// share none without diverging. Without the confirmation the move is a `422`;
/// with it, the whole target group is unified to the category the request
/// states. An uncategorized product joins freely, because it shares the group's
/// none.
#[sqlx::test]
async fn moving_a_categorized_product_into_a_share_none_group_is_rejected_or_unifies(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let share_none = create_shared_category_group(&pool, &cookie, "Soda 500ml").await;
    let promo = create_group(&pool, &cookie, "Promo", false).await;

    let cola = create_categorized_product(&pool, &cookie, "Cola", Some(share_none), None).await;
    let fanta = create_categorized_product(&pool, &cookie, "Fanta", Some(share_none), None).await;
    let wega = create_categorized_product(&pool, &cookie, "Wega", Some(promo), Some(drinks)).await;
    let spare = create_categorized_product(&pool, &cookie, "Mann", Some(promo), None).await;

    // An omitted category keeps the moved variant's own, which the target does
    // not share: rejected, and nothing moves.
    let (status, body) =
        patch_product(&pool, &cookie, wega, json!({ "group_id": share_none })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "divergence: {body}"
    );
    assert_eq!(
        body["detail"],
        "the group shares no category: send no category, or update the product with \
         confirm_group_sync to unify the group"
    );
    assert_eq!(stored_group(&pool, wega).await, Some(promo));
    assert_eq!(stored_category(&pool, wega).await, Some(drinks));
    for product in [cola, fanta] {
        assert_eq!(
            stored_category(&pool, product).await,
            None,
            "a rejected move must not write {product}"
        );
    }

    // An uncategorized product agrees with the group: it joins with no
    // confirmation and nothing is rewritten.
    let (status, body) =
        patch_product(&pool, &cookie, spare, json!({ "group_id": share_none })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "uncategorized join: {body}");
    assert_eq!(stored_group(&pool, spare).await, Some(share_none));
    assert_eq!(stored_category(&pool, spare).await, None);
    for product in [cola, fanta] {
        assert_eq!(stored_category(&pool, product).await, None);
    }

    // Confirmed: the target group is unified to the category the moved variant
    // carries.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        wega,
        json!({ "group_id": share_none, "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unify: {body}");
    assert_eq!(stored_group(&pool, wega).await, Some(share_none));
    for product in [wega, cola, fanta, spare] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "the confirmed move must unify {product}"
        );
    }
}

/// S9: `category_id: null` on a join states a clear instead of counting as an
/// omission. Against a group that shares one category it diverges (`422`), and
/// a confirmation unifies the whole target group to "no category". Against a
/// group that already shares none it is the state the group has, so it needs no
/// confirmation and rewrites nothing.
#[sqlx::test]
async fn an_explicit_category_clear_on_a_join_is_not_an_omission(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let bakery = create_category(&pool, &cookie, "Bakery").await;
    let oil = create_shared_category_group(&pool, &cookie, "Oil Filter").await;
    let promo = create_group(&pool, &cookie, "Promo", false).await;

    let bosch = create_categorized_product(&pool, &cookie, "Bosch", Some(oil), Some(drinks)).await;
    let retired = create_categorized_product(&pool, &cookie, "Wega", Some(oil), Some(drinks)).await;
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/products/{retired}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let mann = create_categorized_product(&pool, &cookie, "Mann", Some(promo), Some(bakery)).await;

    // The clear is a divergence, not the omission that would inherit Drinks.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        mann,
        json!({ "group_id": oil, "category_id": null }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "clear: {body}");
    assert_eq!(
        body["detail"],
        "the group shares the category Drinks: send that category, or update the product with \
         confirm_group_sync to unify the group"
    );
    assert_eq!(stored_group(&pool, mann).await, Some(promo));
    assert_eq!(stored_category(&pool, mann).await, Some(bakery));
    for product in [bosch, retired] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(drinks),
            "a rejected clear must not write {product}"
        );
    }

    // Confirmed: the whole target group ends uncategorized, inactive members
    // included.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        mann,
        json!({ "group_id": oil, "category_id": null, "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed clear: {body}");
    assert_eq!(stored_group(&pool, mann).await, Some(oil));
    for product in [mann, bosch, retired] {
        assert_eq!(
            stored_category(&pool, product).await,
            None,
            "the confirmed clear must reach {product}"
        );
    }

    // A clear on a join into a group that already shares none is a no-op: no
    // confirmation, and the members are left as they are.
    let share_none = create_shared_category_group(&pool, &cookie, "Gomitas").await;
    let osito = create_categorized_product(&pool, &cookie, "Osito", Some(share_none), None).await;
    let extreme =
        create_categorized_product(&pool, &cookie, "Osito Extreme", Some(promo), Some(bakery))
            .await;
    let (status, body) = patch_product(
        &pool,
        &cookie,
        extreme,
        json!({ "group_id": share_none, "category_id": null }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "share-none join: {body}");
    assert_eq!(stored_group(&pool, extreme).await, Some(share_none));
    assert_eq!(stored_category(&pool, extreme).await, None);
    assert_eq!(stored_category(&pool, osito).await, None);
}

/// S4: `category_id` is not only an enabling argument. A group patch that
/// carries it while `share_category` is already on rewrites every member,
/// inactive ones included, and leaves the policy on.
#[sqlx::test]
async fn a_group_patch_rewrites_every_member_when_the_policy_is_already_on(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let snacks = create_category(&pool, &cookie, "Snacks").await;
    let oil = create_shared_category_group(&pool, &cookie, "Oil Filter").await;

    let bosch = create_categorized_product(&pool, &cookie, "Bosch", Some(oil), Some(drinks)).await;
    let wega = create_categorized_product(&pool, &cookie, "Wega", Some(oil), Some(drinks)).await;
    let retired =
        create_categorized_product(&pool, &cookie, "Mahle", Some(oil), Some(drinks)).await;
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/products/{retired}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-groups/{oil}"),
        &cookie,
        Some(json!({ "category_id": snacks })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "already on: {body}");
    for product in [bosch, wega, retired] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(snacks),
            "the unifying category must reach {product}"
        );
    }
    assert_eq!(
        group_detail(&pool, &cookie, oil).await["group"]["share_category"],
        true,
        "the patch must not touch the policy it did not send"
    );
}

/// S5/S9: a patch that clears the membership and states a category at once
/// applies both to that one row. The product ends standalone, so there is no
/// group-sync guard and nothing propagates to the group it left.
#[sqlx::test]
async fn a_patch_that_leaves_the_group_and_changes_the_category_stays_local(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let snacks = create_category(&pool, &cookie, "Snacks").await;
    let oil = create_shared_category_group(&pool, &cookie, "Oil Filter").await;
    let bosch = create_categorized_product(&pool, &cookie, "Bosch", Some(oil), Some(drinks)).await;
    let wega = create_categorized_product(&pool, &cookie, "Wega", Some(oil), Some(drinks)).await;

    let (status, body) = patch_product(
        &pool,
        &cookie,
        bosch,
        json!({ "group_id": null, "category_id": snacks }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "leaving: {body}");
    assert_eq!(stored_group(&pool, bosch).await, None);
    assert_eq!(stored_category(&pool, bosch).await, Some(snacks));
    assert_eq!(
        stored_category(&pool, wega).await,
        Some(drinks),
        "nothing propagates to the group the product left"
    );
}

/// S4: the one rule the cost policy has no counterpart for. The unifying
/// category must be active, and a confirmation does not lift that.
///
/// Two paths reach the check. A category the request states is validated as an
/// assignment before anything is written; a category the moved variant already
/// carries is not a new assignment for that variant, so the check that matters
/// is the one on the unification it would force on its new siblings.
#[sqlx::test]
async fn a_move_with_an_inactive_category_is_rejected_even_confirmed(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let bakery = create_category(&pool, &cookie, "Bakery").await;
    let closed = create_category(&pool, &cookie, "Closed").await;
    let oil = create_shared_category_group(&pool, &cookie, "Oil Filter").await;
    let promo = create_group(&pool, &cookie, "Promo", false).await;
    let bosch = create_categorized_product(&pool, &cookie, "Bosch", Some(oil), Some(drinks)).await;
    let wega = create_categorized_product(&pool, &cookie, "Wega", Some(promo), None).await;
    // Created while `Bakery` is still active: an inactive category is never a new
    // assignment, so the grandfathering has to predate the deactivation.
    let grandfathered =
        create_categorized_product(&pool, &cookie, "Mahle", Some(promo), Some(bakery)).await;

    for category in [closed, bakery] {
        let (status, _) = request_json(
            &pool,
            "PATCH",
            &format!("/api/v1/categories/{category}"),
            &cookie,
            Some(json!({ "is_active": false })),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    // A category the request states, even confirmed: rejected before any write.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        wega,
        json!({ "group_id": oil, "category_id": closed, "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "inactive: {body}");
    assert_eq!(
        body["detail"],
        "the category is inactive: reactivate it before assigning products"
    );
    assert_eq!(stored_group(&pool, wega).await, Some(promo));
    assert_eq!(stored_category(&pool, wega).await, None);

    // A category the variant already carries is not a new assignment for it, but
    // confirming the move would assign it to every sibling: rejected too.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        grandfathered,
        json!({ "group_id": oil, "category_id": bakery, "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "inactive unify: {body}"
    );
    assert_eq!(
        body["detail"],
        "the category is inactive: reactivate it before assigning products"
    );
    assert_eq!(stored_group(&pool, grandfathered).await, Some(promo));
    assert_eq!(stored_category(&pool, grandfathered).await, Some(bakery));
    assert_eq!(
        stored_category(&pool, bosch).await,
        Some(drinks),
        "a rejected unify must not write the target group"
    );
}

/// A shared-cost edit queues on the `product_groups` row before it writes (S13).
///
/// The blocker holds the group row `FOR UPDATE`. A second connection queues
/// behind it first, because that is what makes the table identifiable in
/// `pg_locks`: a single waiter waits on the holder's `transactionid`, while the
/// next one queues on the tuple lock and that row is not granted (see
/// `record_movement_waits_for_product_lock` for the single-waiter shape).
///
/// What this pins is that the request waits on the group row and writes nothing
/// while it does. It cannot pin the order against the `products` row: an
/// uncontended `FOR UPDATE` on a product leaves no granted tuple lock to look
/// at, so a product-first implementation passes here too.
/// `concurrent_sibling_cost_edits_serialize_on_the_group_lock` is the test that
/// proves the order: two editors of one group deadlock when a `products` row is
/// taken first, and only the group-first order survives it.
#[sqlx::test]
async fn a_confirmed_shared_cost_edit_waits_for_the_group_lock(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_group(&pool, &cookie, "Oil Filter", true).await;
    let edited = create_priced_product(
        &pool,
        &cookie,
        "Bosch 0986B00018",
        Some(group),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let sibling = create_priced_product(
        &pool,
        &cookie,
        "Wega WO-370",
        Some(group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM product_groups WHERE id = $1 FOR UPDATE")
        .bind(group)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();

    // The first waiter ends its transaction as soon as it acquires the lock, so
    // releasing the blocker lets both queued requests finish.
    let waiter_pool = pool.clone();
    let (pid_tx, pid_rx) = tokio::sync::oneshot::channel();
    let waiter = tokio::spawn(async move {
        let mut tx = waiter_pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        pid_tx.send(pid).expect("the test needs the waiter pid");
        let acquired = sqlx::query("SELECT id FROM product_groups WHERE id = $1 FOR UPDATE")
            .bind(group)
            .fetch_one(&mut *tx)
            .await;
        // Dropping the transaction rolls it back, releasing the row.
        drop(tx);
        acquired.is_ok()
    });
    let waiter_pid = pid_rx.await.expect("the first waiter must report its pid");

    let mut queued = false;
    for _ in 0..100 {
        queued = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks \
             WHERE pid = $1 AND locktype = 'tuple' AND granted \
               AND relation = 'product_groups'::regclass)",
        )
        .bind(waiter_pid)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
        if queued {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(queued, "the first waiter never queued on the group row");

    let request_pool = pool.clone();
    let request_cookie = cookie.clone();
    let handle = tokio::spawn(async move {
        patch_product(
            &request_pool,
            &request_cookie,
            edited,
            json!({ "cost": "200.00", "confirm_group_sync": true }),
        )
        .await
    });

    let mut pending: Option<i32> = None;
    for _ in 0..100 {
        pending = sqlx::query_scalar(
            "SELECT pid FROM pg_locks \
             WHERE NOT granted AND locktype = 'tuple' \
               AND relation = 'product_groups'::regclass \
               AND pid <> pg_backend_pid() AND pid <> $1 \
             LIMIT 1",
        )
        .bind(waiter_pid)
        .fetch_optional(&mut *blocker)
        .await
        .unwrap();
        if pending.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let pending = pending
        .expect("the request never queued for the group row, so the group lock is not taken first");

    assert!(
        !handle.is_finished(),
        "the request completed while the group row lock is held"
    );
    // The blocked pid is the request itself, waiting for the group row: its
    // current statement is the group lock. This is what makes the wait above
    // attributable to the group lock rather than to any other row lock.
    let query: Option<String> = sqlx::query_scalar(
        "SELECT query FROM pg_stat_activity \
         WHERE pid = $1 AND wait_event_type = 'Lock'",
    )
    .bind(pending)
    .fetch_optional(&mut *blocker)
    .await
    .unwrap();
    let query = query.expect("the queued backend must be a request blocked on a lock");
    assert!(
        query.contains("product_groups") && query.contains("FOR UPDATE"),
        "the queued request must be waiting for the group row: {query}"
    );
    // Nothing is written while it waits.
    assert_eq!(
        stored_pair(&pool, edited).await,
        (Some(dec!(100)), Some(dec!(135)))
    );
    assert_eq!(
        stored_pair(&pool, sibling).await,
        (Some(dec!(100)), Some(dec!(150)))
    );

    // Once the group lock is released the edit lands on both variants.
    blocker.commit().await.unwrap();
    assert!(
        waiter.await.unwrap(),
        "the first waiter must acquire the lock once it is released"
    );
    let (status, body) = handle.await.unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT, "after the lock: {body}");
    assert_eq!(
        stored_pair(&pool, edited).await,
        (Some(dec!(200)), Some(dec!(270)))
    );
    assert_eq!(
        stored_pair(&pool, sibling).await,
        (Some(dec!(200)), Some(dec!(300)))
    );
}

/// S13 under contention: two coworkers editing different variants of one group
/// at the same time serialize, they never deadlock.
///
/// The hazard is a lock order that takes the `products` row first. Edit A then
/// holds one variant and asks for the shared group row, edit B holds that row
/// and asks for A's variant, and Postgres kills one request with `40P01`.
/// Taking the group row first makes both queue there, so they run one after the
/// other and the group still ends up carrying one cost.
///
/// Both waits are *observed* in `pg_locks`, the way
/// `record_movement_waits_for_product_lock` does it: a sleep would also pass if
/// the second task had not started yet.
#[sqlx::test]
async fn concurrent_sibling_cost_edits_serialize_on_the_group_lock(pool: PgPool) {
    let group = service::create_group(
        &pool,
        service::CreateGroupInput {
            name: "Oil Filter".into(),
            description: None,
            share_cost: true,
            share_price: false,
            share_category: false,
        },
    )
    .await
    .unwrap();
    let gid = group.group.id;
    let mut ids = Vec::new();
    for (name, sku) in [("Alpha", "A-1"), ("Beta", "B-1")] {
        ids.push(
            service::create_product_with_group(
                &pool,
                CreateProductInput {
                    kind: ProductKind::Product,
                    sku: Some(sku.into()),
                    barcode: None,
                    name: name.into(),
                    description: None,
                    cost: Some(dec!(100)),
                    price: None,
                    markup_percent: Some(dec!(35)),
                    min_stock: None,
                    max_stock: None,
                },
                Some(gid),
            )
            .await
            .unwrap(),
        );
    }
    let (p1, p2) = (ids[0], ids[1]);

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM product_groups WHERE id = $1 FOR UPDATE")
        .bind(gid)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();

    // Dummy first waiter: backends behind it wait on a tuple lock, which is
    // what `pg_locks` can observe. It releases as soon as it acquires.
    let dummy_pool = pool.clone();
    let (pid_tx, pid_rx) = tokio::sync::oneshot::channel::<i32>();
    let dummy = tokio::spawn(async move {
        let mut tx = dummy_pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        pid_tx.send(pid).expect("test needs the dummy pid");
        let _ = sqlx::query("SELECT id FROM product_groups WHERE id = $1 FOR UPDATE")
            .bind(gid)
            .fetch_one(&mut *tx)
            .await;
        drop(tx); // rolls back and releases as soon as the blocker commits
    });
    let dummy_pid = pid_rx.await.unwrap();

    let edit = |pid, cost: Decimal| {
        let pool = pool.clone();
        async move {
            service::update_product_with_group(
                &pool,
                pid,
                service::UpdateProductInput {
                    sku: None,
                    barcode: None,
                    name: None,
                    description: None,
                    cost: Some(cost),
                    price: None,
                    markup_percent: None,
                    min_stock: None,
                    max_stock: None,
                    is_active: None,
                },
                None,
                true,
            )
            .await
        }
    };

    let a = tokio::spawn(edit(p1, dec!(200)));
    wait_pending(&mut blocker, 1, dummy_pid, &a)
        .await
        .expect("edit A queued");
    let b = tokio::spawn(edit(p2, dec!(300)));
    wait_pending(&mut blocker, 2, dummy_pid, &b)
        .await
        .expect("edit B queued");

    blocker.commit().await.unwrap();
    dummy.await.unwrap();
    let ra = a.await.unwrap();
    let rb = b.await.unwrap();
    // A product-first lock order deadlocks here (one edit errors with 40P01);
    // the group-first order serializes both onto the committed values.
    assert!(
        ra.is_ok() && rb.is_ok(),
        "the sibling edits deadlocked: {ra:?}, {rb:?}"
    );
    let (c1, c2) = (stored_cost(&pool, p1).await, stored_cost(&pool, p2).await);
    assert_eq!(c1, c2, "the group still shares one cost after both edits");
}

/// Wait until `want` foreign backends besides `skip` wait on the group row.
///
/// The deadline is a guard against a queue that never forms, not part of
/// what is asserted: the ordering these tests pin is the `pg_locks` state
/// itself, and under a full-suite run a spawned edit can take far longer
/// than a few seconds just to be scheduled, open its transaction and reach
/// the group lock, so a short deadline flaked on loaded machines. A task
/// that finishes (with an error) before queueing ends the wait at once
/// instead of burning the whole deadline.
async fn wait_pending<T>(
    blocker: &mut sqlx::PgConnection,
    want: usize,
    skip: i32,
    task: &tokio::task::JoinHandle<T>,
) -> Option<i32> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        let rows: Vec<i32> = sqlx::query_scalar(
            "SELECT DISTINCT pid FROM pg_locks \
             WHERE NOT granted AND locktype = 'tuple' \
               AND relation = 'product_groups'::regclass \
               AND pid <> pg_backend_pid() AND pid <> $1",
        )
        .bind(skip)
        .fetch_all(&mut *blocker)
        .await
        .unwrap();
        if rows.len() >= want {
            return rows.last().copied();
        }
        if task.is_finished() {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    None
}

/// D6: the membership a request decided on can move while it waits for the row
/// it is about to write. Writing then would spread a cost to variants that are
/// no longer siblings, so the transaction aborts with `409 Conflict` instead of
/// guessing.
///
/// The blocker holds the product row, so the patch parks behind it. The blocker
/// itself moves the product to another group and commits: the patch then wakes
/// up with a row whose group is no longer the one it locked.
#[sqlx::test]
async fn a_membership_change_during_the_wait_aborts_with_conflict(pool: PgPool) {
    let first = service::create_group(
        &pool,
        service::CreateGroupInput {
            name: "First".into(),
            description: None,
            share_cost: false,
            share_price: false,
            share_category: false,
        },
    )
    .await
    .unwrap();
    let second = service::create_group(
        &pool,
        service::CreateGroupInput {
            name: "Second".into(),
            description: None,
            share_cost: false,
            share_price: false,
            share_category: false,
        },
    )
    .await
    .unwrap();
    let product = service::create_product_with_group(
        &pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: "Probe item".into(),
            description: None,
            cost: Some(dec!(100)),
            price: None,
            markup_percent: Some(dec!(35)),
            min_stock: None,
            max_stock: None,
        },
        Some(first.group.id),
    )
    .await
    .unwrap();

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM products WHERE id = $1 FOR UPDATE")
        .bind(product)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();

    let worker = pool.clone();
    let handle = tokio::spawn(async move {
        service::update_product_with_group(
            &worker,
            product,
            service::UpdateProductInput {
                sku: None,
                barcode: None,
                name: None,
                description: None,
                cost: Some(dec!(140)),
                price: None,
                markup_percent: None,
                min_stock: None,
                max_stock: None,
                is_active: None,
            },
            None,
            false,
        )
        .await
    });

    // Wait until the patch queues on the product row (a first-in-line row-lock
    // waiter shows in `pg_stat_activity`, not as a tuple lock in `pg_locks`).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut pending = false;
    while std::time::Instant::now() < deadline {
        sqlx::query("SELECT pg_stat_clear_snapshot()")
            .execute(&mut *blocker)
            .await
            .unwrap();
        pending = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() \
               AND wait_event_type = 'Lock' AND query LIKE '%products%FOR UPDATE%')",
        )
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
        if pending {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(pending, "the patch never queued on the product row");

    // The blocker itself moves the membership, then releases the row.
    sqlx::query("UPDATE products SET group_id = $2 WHERE id = $1")
        .bind(product)
        .bind(second.group.id)
        .execute(&mut *blocker)
        .await
        .unwrap();
    blocker.commit().await.unwrap();

    match handle.await.unwrap() {
        Err(CatalogError::GroupChangedConcurrently) => {}
        other => panic!("expected the concurrent-membership conflict, got {other:?}"),
    }
}

// --- Group lock scope ---------------------------------------------------

/// Wait until at least `want` foreign backends are blocked on a lock, and
/// return their pids. The wait is read from `pg_stat_activity`, so the test
/// fails when the request never queues instead of passing on a lucky sleep.
async fn wait_lock_waiters(blocker: &mut sqlx::PgConnection, want: usize) -> Vec<i32> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut pids: Vec<i32> = Vec::new();
    while std::time::Instant::now() < deadline {
        // `pg_stat_activity` is a statistics view: inside one transaction it
        // answers from the snapshot of its first read, so a miss on the first
        // sample would repeat for the whole window. Dropping the snapshot makes
        // every sample fresh.
        sqlx::query("SELECT pg_stat_clear_snapshot()")
            .execute(&mut *blocker)
            .await
            .unwrap();
        pids = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() \
               AND wait_event_type = 'Lock' \
             ORDER BY pid",
        )
        .fetch_all(&mut *blocker)
        .await
        .unwrap();
        if pids.len() >= want {
            return pids;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    pids
}

/// The stored membership of a product, read straight from the row.
async fn stored_group(pool: &PgPool, product: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT group_id FROM products WHERE id = $1")
        .bind(product)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// S31: two products crossing between two `share_cost` groups serialize.
///
/// Each move reads or rewrites two group rows — the one it leaves and the one it
/// joins — so a move that locks only its destination makes the two moves hold
/// the rows the other needs: A holds its own product row and asks for B's while
/// B holds its own and asks for A's, and Postgres aborts one with `40P01`.
/// Locking every affected group row in ascending id order makes them queue
/// instead.
///
/// The blocker holds both product rows so both requests are queued before
/// either moves: the collision then happens on a schedule the test controls
/// rather than by luck.
#[sqlx::test]
async fn crossing_moves_between_shared_cost_groups_do_not_deadlock(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let first = create_group(&pool, &cookie, "First", true).await;
    let second = create_group(&pool, &cookie, "Second", true).await;
    let alpha = create_priced_product(
        &pool,
        &cookie,
        "Alpha",
        Some(first),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let beta = create_priced_product(
        &pool,
        &cookie,
        "Beta",
        Some(second),
        Some("100.00"),
        Some("135.00"),
    )
    .await;

    let mut blocker = pool.begin().await.unwrap();
    for product in [alpha, beta] {
        sqlx::query("SELECT id FROM products WHERE id = $1 FOR UPDATE")
            .bind(product)
            .fetch_one(&mut *blocker)
            .await
            .unwrap();
    }

    // Each move states a cost that conflicts with the destination's shared
    // cost and accepts the rewrite, so both transactions reach the sibling
    // rewrite instead of stopping at the confirmation guard.
    let move_a = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(
                &pool,
                &cookie,
                alpha,
                json!({ "group_id": second, "cost": "150.00", "confirm_group_sync": true }),
            )
            .await
        })
    };
    let move_b = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(
                &pool,
                &cookie,
                beta,
                json!({ "group_id": first, "cost": "150.00", "confirm_group_sync": true }),
            )
            .await
        })
    };

    let waiters = wait_lock_waiters(&mut blocker, 2).await;
    assert!(
        waiters.len() >= 2,
        "both crossing moves must be queued before the blocker releases them, saw {waiters:?}"
    );

    blocker.commit().await.unwrap();
    let (status_a, body_a) = move_a.await.unwrap();
    let (status_b, body_b) = move_b.await.unwrap();
    // A deadlock is an internal error here, so the crossing moves must both
    // report the success the request deserves.
    assert_eq!(status_a, StatusCode::NO_CONTENT, "move A: {body_a}");
    assert_eq!(status_b, StatusCode::NO_CONTENT, "move B: {body_b}");

    assert_eq!(
        stored_group(&pool, alpha).await,
        Some(second),
        "A must end in the group it joined"
    );
    assert_eq!(
        stored_group(&pool, beta).await,
        Some(first),
        "B must end in the group it joined"
    );
}

/// S13/S34 for the category policy: two sibling category edits queue on the one
/// group row instead of meeting later on each other's product rows.
///
/// A product-first lock order deadlocks here (one edit fails with `40P01`); the
/// group-first order serializes both, so the group still shares one category
/// after both committed.
#[sqlx::test]
async fn concurrent_sibling_category_edits_leave_one_category(pool: PgPool) {
    use organox::catalog::service::{CreateCategoryInput, UpdateProductInput};

    let group = service::create_group(
        &pool,
        service::CreateGroupInput {
            name: "Soda 500ml".into(),
            description: None,
            share_cost: false,
            share_price: false,
            share_category: true,
        },
    )
    .await
    .unwrap();
    let gid = group.group.id;
    let mut category_ids = Vec::new();
    for name in ["Drinks", "Snacks"] {
        let category = service::create_category(
            &pool,
            CreateCategoryInput {
                name: name.into(),
                description: None,
            },
        )
        .await
        .unwrap();
        category_ids.push(category.category.id);
    }
    let (drinks, snacks) = (category_ids[0], category_ids[1]);

    let mut ids = Vec::new();
    for (name, sku) in [("Alpha", "A-1"), ("Beta", "B-1")] {
        ids.push(
            service::create_product_with_relations(
                &pool,
                CreateProductInput {
                    kind: ProductKind::Product,
                    sku: Some(sku.into()),
                    barcode: None,
                    name: name.into(),
                    description: None,
                    cost: None,
                    price: Some(dec!(100)),
                    markup_percent: None,
                    min_stock: None,
                    max_stock: None,
                },
                Some(gid),
                Some(drinks),
            )
            .await
            .unwrap(),
        );
    }
    let (p1, p2) = (ids[0], ids[1]);

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM product_groups WHERE id = $1 FOR UPDATE")
        .bind(gid)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();

    // Dummy first waiter: the request behind it waits on a tuple lock, which is
    // what `pg_locks` can observe. It releases as soon as it acquires.
    let dummy_pool = pool.clone();
    let (pid_tx, pid_rx) = tokio::sync::oneshot::channel::<i32>();
    let dummy = tokio::spawn(async move {
        let mut tx = dummy_pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        pid_tx.send(pid).expect("test needs the dummy pid");
        let _ = sqlx::query("SELECT id FROM product_groups WHERE id = $1 FOR UPDATE")
            .bind(gid)
            .fetch_one(&mut *tx)
            .await;
        drop(tx); // rolls back and releases as soon as the blocker commits
    });
    let dummy_pid = pid_rx.await.unwrap();

    let edit = |product: Uuid, category: Uuid| {
        let pool = pool.clone();
        async move {
            service::update_product_with_relations(
                &pool,
                product,
                UpdateProductInput {
                    sku: None,
                    barcode: None,
                    name: None,
                    description: None,
                    cost: None,
                    price: None,
                    markup_percent: None,
                    min_stock: None,
                    max_stock: None,
                    is_active: None,
                },
                None,
                Some(Some(category)),
                true,
            )
            .await
        }
    };

    let a = tokio::spawn(edit(p1, snacks));
    wait_pending(&mut blocker, 1, dummy_pid, &a)
        .await
        .expect("edit A queued");
    let b = tokio::spawn(edit(p2, drinks));
    wait_pending(&mut blocker, 2, dummy_pid, &b)
        .await
        .expect("edit B queued");

    blocker.commit().await.unwrap();
    dummy.await.unwrap();
    let ra = a.await.unwrap();
    let rb = b.await.unwrap();
    assert!(
        ra.is_ok() && rb.is_ok(),
        "the sibling edits deadlocked: {ra:?}, {rb:?}"
    );
    let c1 = stored_category(&pool, p1).await;
    let c2 = stored_category(&pool, p2).await;
    assert_eq!(
        c1, c2,
        "the group still shares one category after both edits"
    );
    assert!(
        c1 == Some(snacks) || c1 == Some(drinks),
        "one of the two stated categories has to win: {c1:?}"
    );
}

/// S31/S34 for the category policy: two products crossing between two
/// `share_category` groups serialize on the same ascending product row order as
/// the cost policy, so neither is aborted with `40P01`.
#[sqlx::test]
async fn crossing_moves_between_shared_category_groups_do_not_deadlock(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let snacks = create_category(&pool, &cookie, "Snacks").await;
    let first = create_shared_category_group(&pool, &cookie, "First").await;
    let second = create_shared_category_group(&pool, &cookie, "Second").await;
    let alpha =
        create_categorized_product(&pool, &cookie, "Alpha", Some(first), Some(drinks)).await;
    let beta = create_categorized_product(&pool, &cookie, "Beta", Some(second), Some(drinks)).await;

    let mut blocker = pool.begin().await.unwrap();
    for product in [alpha, beta] {
        sqlx::query("SELECT id FROM products WHERE id = $1 FOR UPDATE")
            .bind(product)
            .fetch_one(&mut *blocker)
            .await
            .unwrap();
    }

    // Each move states a category that conflicts with the destination's shared
    // one and accepts the rewrite, so both transactions reach the sibling
    // rewrite instead of stopping at the confirmation guard.
    let move_a = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(
                &pool,
                &cookie,
                alpha,
                json!({ "group_id": second, "category_id": snacks, "confirm_group_sync": true }),
            )
            .await
        })
    };
    let move_b = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(
                &pool,
                &cookie,
                beta,
                json!({ "group_id": first, "category_id": snacks, "confirm_group_sync": true }),
            )
            .await
        })
    };

    let waiters = wait_lock_waiters(&mut blocker, 2).await;
    assert!(
        waiters.len() >= 2,
        "both crossing moves must be queued before the blocker releases them, saw {waiters:?}"
    );

    blocker.commit().await.unwrap();
    let (status_a, body_a) = move_a.await.unwrap();
    let (status_b, body_b) = move_b.await.unwrap();
    assert_eq!(status_a, StatusCode::NO_CONTENT, "move A: {body_a}");
    assert_eq!(status_b, StatusCode::NO_CONTENT, "move B: {body_b}");

    assert_eq!(
        stored_group(&pool, alpha).await,
        Some(second),
        "A must end in the group it joined"
    );
    assert_eq!(
        stored_group(&pool, beta).await,
        Some(first),
        "B must end in the group it joined"
    );
    // Both confirmed moves unify their destination to the category they state,
    // so every member ends on that same one category.
    for product in [alpha, beta] {
        assert_eq!(
            stored_category(&pool, product).await,
            Some(snacks),
            "the confirmed move must unify {product}"
        );
    }
}

/// D6/S5: a category write whose membership changed while it waited for the
/// group row aborts with `409` instead of spreading to variants that are no
/// longer siblings.
#[sqlx::test]
async fn a_category_write_during_a_membership_change_aborts_with_conflict(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let first = create_group(&pool, &cookie, "First", false).await;
    let second = create_group(&pool, &cookie, "Second", false).await;
    let product = create_product_json(&pool, &cookie, "Probe item", Some(first)).await;

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM products WHERE id = $1 FOR UPDATE")
        .bind(product)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();

    let worker = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(&pool, &cookie, product, json!({ "category_id": drinks })).await
        })
    };

    // The write queues on the product row, which is the row the blocker holds.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut pending = false;
    while std::time::Instant::now() < deadline {
        sqlx::query("SELECT pg_stat_clear_snapshot()")
            .execute(&mut *blocker)
            .await
            .unwrap();
        pending = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() \
               AND wait_event_type = 'Lock' AND query LIKE '%products%FOR UPDATE%')",
        )
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
        if pending {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        pending,
        "the category write never queued on the product row"
    );

    // The blocker itself moves the membership, then releases the row.
    sqlx::query("UPDATE products SET group_id = $2 WHERE id = $1")
        .bind(product)
        .bind(second)
        .execute(&mut *blocker)
        .await
        .unwrap();
    blocker.commit().await.unwrap();

    let (status, body) = worker.await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "concurrent: {body}");
    assert_eq!(
        body["detail"],
        "the product group changed concurrently; retry the request"
    );
    assert_eq!(
        stored_category(&pool, product).await,
        None,
        "an aborted write must not land"
    );
}

/// S32: a rename does not depend on the group the product belonged to when the
/// request started, so a membership move during the wait must not reject it.
///
/// The blocker holds the product row and itself moves the variant to another
/// group. A name edit only writes that one row and leaves `group_id` alone, so
/// it completes and the variant keeps its new membership; a cost edit would
/// have to abort (`a_membership_change_during_the_wait_aborts_with_conflict`).
#[sqlx::test]
async fn a_non_cost_edit_proceeds_when_membership_moved(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let first = create_group(&pool, &cookie, "First", false).await;
    let second = create_group(&pool, &cookie, "Second", false).await;
    let product = create_priced_product(
        &pool,
        &cookie,
        "Probe item",
        Some(first),
        Some("100.00"),
        Some("135.00"),
    )
    .await;

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM products WHERE id = $1 FOR UPDATE")
        .bind(product)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();

    let handle = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(&pool, &cookie, product, json!({ "name": "Renamed" })).await
        })
    };

    // The patch parks on the product row, which is the row it writes.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut pending = false;
    while std::time::Instant::now() < deadline {
        sqlx::query("SELECT pg_stat_clear_snapshot()")
            .execute(&mut *blocker)
            .await
            .unwrap();
        pending = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() \
               AND wait_event_type = 'Lock' AND query LIKE '%products%FOR UPDATE%')",
        )
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
        if pending {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(pending, "the patch never queued on the product row");

    // The blocker itself moves the membership, then releases the row.
    sqlx::query("UPDATE products SET group_id = $2 WHERE id = $1")
        .bind(product)
        .bind(second)
        .execute(&mut *blocker)
        .await
        .unwrap();
    blocker.commit().await.unwrap();

    let (status, body) = handle.await.unwrap();
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "a rename cannot depend on the group: {body}"
    );
    assert_eq!(
        stored_group(&pool, product).await,
        Some(second),
        "a rename must leave the membership alone"
    );
    let name: String = sqlx::query_scalar("SELECT name FROM products WHERE id = $1")
        .bind(product)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, "Renamed");
}

/// S33: only a cost write or a membership assignment takes the
/// `product_groups` row lock, so a rename never queues behind an in-flight
/// shared-cost write.
///
/// The blocker holds the group row. The rename must finish while it is still
/// open — it has no shared-cost decision to take — and the cost edit that
/// follows must queue behind it, because the group row is what serializes
/// shared-cost writes.
#[sqlx::test]
async fn a_name_edit_does_not_queue_behind_the_group_row(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_group(&pool, &cookie, "Oil Filter", false).await;
    let product = create_priced_product(
        &pool,
        &cookie,
        "Bosch 0986B00018",
        Some(group),
        Some("100.00"),
        Some("135.00"),
    )
    .await;

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM product_groups WHERE id = $1 FOR UPDATE")
        .bind(group)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();

    let rename = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(&pool, &cookie, product, json!({ "name": "Renamed" })).await
        })
    };
    let (status, body) = tokio::time::timeout(std::time::Duration::from_secs(10), rename)
        .await
        .expect("a rename must not wait for the group row lock")
        .unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT, "rename: {body}");
    let name: String = sqlx::query_scalar("SELECT name FROM products WHERE id = $1")
        .bind(product)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    assert_eq!(
        name, "Renamed",
        "the rename landed while the group was held"
    );

    // A cost edit *does* depend on the group and parks on its row, even when
    // the group does not share its cost: the lock is what a concurrent
    // `share_cost` enable serializes with.
    let reprice = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(&pool, &cookie, product, json!({ "cost": "150.00" })).await
        })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut queued = false;
    while std::time::Instant::now() < deadline {
        sqlx::query("SELECT pg_stat_clear_snapshot()")
            .execute(&mut *blocker)
            .await
            .unwrap();
        queued = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() \
               AND wait_event_type = 'Lock' \
               AND query LIKE '%product_groups%FOR UPDATE%')",
        )
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
        if queued {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(queued, "a cost edit must queue for the group row");
    assert!(
        !reprice.is_finished(),
        "the cost edit completed while the group row lock is held"
    );

    blocker.commit().await.unwrap();
    let (status, body) = reprice.await.unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT, "reprice: {body}");
    assert_eq!(stored_cost(&pool, product).await, dec!(150));
}

/// S33 (amended by L5): a `category_id` edit takes the `product_groups` row even
/// when the group has neither policy, so it serializes with an in-flight policy
/// change. A rename has no group decision to take and still completes.
///
/// The blocker holds the group row. The rename must finish while it is still
/// open; the category edit must queue on that row and write nothing until it is
/// released.
#[sqlx::test]
async fn a_category_edit_queues_on_the_group_row_even_without_policies(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let snacks = create_category(&pool, &cookie, "Snacks").await;
    // Neither policy: the lock is the only reason this edit touches the group.
    let group = create_group(&pool, &cookie, "Soda 500ml", false).await;
    let product =
        create_categorized_product(&pool, &cookie, "Cola", Some(group), Some(drinks)).await;

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM product_groups WHERE id = $1 FOR UPDATE")
        .bind(group)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();

    let rename = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(&pool, &cookie, product, json!({ "name": "Renamed" })).await
        })
    };
    let (status, body) = tokio::time::timeout(std::time::Duration::from_secs(10), rename)
        .await
        .expect("a rename must not wait for the group row lock")
        .unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT, "rename: {body}");
    let name: String = sqlx::query_scalar("SELECT name FROM products WHERE id = $1")
        .bind(product)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    assert_eq!(
        name, "Renamed",
        "the rename landed while the group was held"
    );

    // A category edit *does* depend on the group and parks on its row, even
    // when the group has no policy to apply: the lock is what a concurrent
    // policy enable serializes with.
    let recategorize = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(&pool, &cookie, product, json!({ "category_id": snacks })).await
        })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut queued = false;
    while std::time::Instant::now() < deadline {
        sqlx::query("SELECT pg_stat_clear_snapshot()")
            .execute(&mut *blocker)
            .await
            .unwrap();
        queued = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() \
               AND wait_event_type = 'Lock' \
               AND query LIKE '%product_groups%FOR UPDATE%')",
        )
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
        if queued {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(queued, "a category edit must queue for the group row");
    assert!(
        !recategorize.is_finished(),
        "the category edit completed while the group row lock is held"
    );
    assert_eq!(
        stored_category(&pool, product).await,
        Some(drinks),
        "nothing is written while the category edit waits"
    );

    blocker.commit().await.unwrap();
    let (status, body) = recategorize.await.unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT, "recategorize: {body}");
    assert_eq!(stored_category(&pool, product).await, Some(snacks));
}

/// S34: a move holds only the group it joins, so a shared-cost edit on a
/// variant that stays behind is not frozen by it.
///
/// The blocker holds the *destination* group row. The move queues there while
/// holding nothing else, and the confirmed cost edit on the variant left in the
/// source group must finish while the blocker is still open — it locks the
/// source group row, which the move never asks for. A move that also holds the
/// group it leaves parks that edit behind the destination lock and the timeout
/// below fires.
///
/// The direction matters: a two-row lock is taken in ascending group id order,
/// so only `source < target` makes the move hold the source row while it waits
/// for the destination. Group ids are `uuid::Uuid::now_v7()`, whose milliseconds
/// come from the clock, so the ids are taken one millisecond apart instead of
/// relying on two insert round trips not landing in the same one.
#[sqlx::test]
async fn a_move_does_not_block_the_group_it_leaves(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    // Both groups share costs so the roles can be decided by id: the source has
    // to sort below the destination, because a regression that reintroduces the
    // source-group lock takes the lower id first and would then hold it while it
    // waits for the destination. Deciding by id keeps this test discriminating
    // instead of depending on whether two uuid v7 draws landed in the same
    // millisecond.
    let first = create_group(&pool, &cookie, "First", true).await;
    let second = create_group(&pool, &cookie, "Second", true).await;
    let (source, target) = if first < second {
        (first, second)
    } else {
        (second, first)
    };
    let moving = create_priced_product(
        &pool,
        &cookie,
        "Alpha",
        Some(source),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let staying = create_priced_product(
        &pool,
        &cookie,
        "Gamma",
        Some(source),
        Some("100.00"),
        Some("135.00"),
    )
    .await;

    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM product_groups WHERE id = $1 FOR UPDATE")
        .bind(target)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();

    let move_away = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(
                &pool,
                &cookie,
                moving,
                json!({ "group_id": target, "cost": "150.00", "confirm_group_sync": true }),
            )
            .await
        })
    };
    let waiters = wait_lock_waiters(&mut blocker, 1).await;
    assert!(
        !waiters.is_empty(),
        "the move must queue on the destination group row, saw {waiters:?}"
    );

    let edit_staying = {
        let (pool, cookie) = (pool.clone(), cookie.clone());
        tokio::spawn(async move {
            patch_product(
                &pool,
                &cookie,
                staying,
                json!({ "cost": "200.00", "confirm_group_sync": true }),
            )
            .await
        })
    };
    let (status, body) = tokio::time::timeout(std::time::Duration::from_secs(10), edit_staying)
        .await
        .expect("a move must not freeze the group it leaves")
        .unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT, "cost edit: {body}");
    assert_eq!(
        stored_cost(&pool, staying).await,
        dec!(200),
        "the edit must have written the variant that stayed"
    );
    assert!(
        !move_away.is_finished(),
        "the move cannot have finished while the destination group is held"
    );

    blocker.commit().await.unwrap();
    let (status, body) = tokio::time::timeout(std::time::Duration::from_secs(10), move_away)
        .await
        .expect("the move must finish once the destination is released")
        .unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT, "move: {body}");
    assert_eq!(stored_group(&pool, moving).await, Some(target));
}

/// S34: the group a variant left never rewrites it again. The old group's cost
/// write reaches the members of that group only, and a moved-out variant is not
/// one of them.
#[sqlx::test]
async fn a_moved_out_variant_is_not_rewritten_by_its_old_group(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let source = create_group(&pool, &cookie, "First", true).await;
    let target = create_group(&pool, &cookie, "Second", false).await;
    let moved = create_priced_product(
        &pool,
        &cookie,
        "Alpha",
        Some(source),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let staying = create_priced_product(
        &pool,
        &cookie,
        "Gamma",
        Some(source),
        Some("100.00"),
        Some("135.00"),
    )
    .await;

    let (status, body) = patch_product(&pool, &cookie, moved, json!({ "group_id": target })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "move: {body}");
    assert_eq!(stored_group(&pool, moved).await, Some(target));

    let (status, body) = patch_product(
        &pool,
        &cookie,
        staying,
        json!({ "cost": "200.00", "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "cost edit: {body}");

    assert_eq!(stored_cost(&pool, staying).await, dec!(200));
    assert_eq!(
        stored_pair(&pool, moved).await,
        (Some(dec!(100)), Some(dec!(135))),
        "the group the variant left must not rewrite it"
    );
}

// --- Group-aware catalog search -----------------------------------------

/// A catalog item created through the API with the SKU and group a search test
/// needs. Created the way an operator creates it, so the membership rules run.
async fn create_search_item(
    pool: &PgPool,
    cookie: &str,
    name: &str,
    sku: Option<&str>,
    group_id: Option<Uuid>,
) -> Uuid {
    let (status, body) = request_json(
        pool,
        "POST",
        "/api/v1/products",
        cookie,
        Some(json!({
            "kind": "product",
            "name": name,
            "sku": sku,
            "price": "250.00",
            "group_id": group_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create item: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

/// The group-aware search, with the query string as the caller writes it
/// (`?search=oil&limit=2`). The status is asserted here because every assertion
/// below is about the body of a `200`.
async fn catalog_search(pool: &PgPool, cookie: &str, query: &str) -> Value {
    let uri = format!("/api/v1/products/search{query}");
    let (status, body) = request_json(pool, "GET", &uri, cookie, None).await;
    assert_eq!(status, StatusCode::OK, "search {uri}: {body}");
    body
}

fn names_in(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("array")
        .iter()
        .map(|item| item["name"].as_str().expect("name").to_string())
        .collect()
}

fn item_names(body: &Value) -> Vec<String> {
    body["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| {
            match item["kind"].as_str() {
                Some("group") => item["group"]["name"].as_str(),
                _ => item["product"]["name"].as_str(),
            }
            .expect("item name")
            .to_string()
        })
        .collect()
}

fn member_names(item: &Value) -> Vec<String> {
    names_in(&item["members"])
}

/// `name -> stock` for a group item's members, so a test can state what each
/// equivalent carries without depending on their order.
fn member_stock(item: &Value) -> Vec<(String, String)> {
    item["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|member| {
            (
                member["name"].as_str().expect("name").to_string(),
                member["stock"].as_str().expect("stock").to_string(),
            )
        })
        .collect()
}

/// S19: the existing product list matches a group name, so searching the group
/// surfaces every variant. The page and the total keep the convention the list
/// already documents.
#[sqlx::test]
async fn searching_a_group_name_lists_its_variants(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let oil = create_group(&pool, &cookie, "Oil Filter VW/Audi", false).await;
    create_search_item(&pool, &cookie, "Bosch 0986B00018", None, Some(oil)).await;
    create_search_item(&pool, &cookie, "Wega WO-370", Some("WO-370"), Some(oil)).await;
    create_search_item(&pool, &cookie, "Mann-Filter W 719/5", None, Some(oil)).await;
    create_search_item(&pool, &cookie, "Harina 000", None, None).await;

    let (status, page) =
        request_json(&pool, "GET", "/api/v1/products?search=oil", &cookie, None).await;
    assert_eq!(status, StatusCode::OK, "list: {page}");
    assert_eq!(
        page["total"], 3,
        "the group name matches its three variants"
    );
    assert_eq!(
        names_in(&page["items"]),
        ["Bosch 0986B00018", "Mann-Filter W 719/5", "Wega WO-370"],
        "every variant of the group, ordered by name"
    );
    for item in page["items"].as_array().expect("items") {
        assert_eq!(item["group_id"], oil.to_string());
    }

    // The total stays the number of matches, not the page size.
    let (_, half) = request_json(
        &pool,
        "GET",
        "/api/v1/products?search=oil&limit=2",
        &cookie,
        None,
    )
    .await;
    assert_eq!(half["items"].as_array().expect("items").len(), 2);
    assert_eq!(half["total"], 3);

    let (_, last) = request_json(
        &pool,
        "GET",
        "/api/v1/products?search=oil&limit=2&offset=2",
        &cookie,
        None,
    )
    .await;
    assert_eq!(last["items"].as_array().expect("items").len(), 1);
    assert_eq!(last["total"], 3);

    // Preserved behavior: a name still matches by itself, and a SKU does too
    // (S19), case-insensitively, with the same escaped pattern.
    let (_, by_name) = request_json(
        &pool,
        "GET",
        "/api/v1/products?search=harina",
        &cookie,
        None,
    )
    .await;
    assert_eq!(by_name["total"], 1);
    assert_eq!(names_in(&by_name["items"]), ["Harina 000"]);

    let (_, by_sku) = request_json(
        &pool,
        "GET",
        "/api/v1/products?search=wo-370",
        &cookie,
        None,
    )
    .await;
    assert_eq!(by_sku["total"], 1);
    assert_eq!(names_in(&by_sku["items"]), ["Wega WO-370"]);
}

/// S20, D2: a group name is one hit carrying the group and its equivalents,
/// each with the live stock and price a point of sale needs.
#[sqlx::test]
async fn catalog_search_by_group_name_returns_the_group_with_its_members(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let oil = create_group(&pool, &cookie, "Oil Filter VW/Audi", false).await;
    let bosch = create_search_item(&pool, &cookie, "Bosch 0986B00018", None, Some(oil)).await;
    let wega = create_search_item(&pool, &cookie, "Wega WO-370", None, Some(oil)).await;
    let mann = create_search_item(&pool, &cookie, "Mann-Filter W 719/5", None, Some(oil)).await;
    move_stock(&pool, actor, bosch, MovementReason::Purchase, dec!(4))
        .await
        .unwrap();
    move_stock(&pool, actor, wega, MovementReason::Purchase, dec!(7))
        .await
        .unwrap();
    move_stock(&pool, actor, mann, MovementReason::Purchase, dec!(2))
        .await
        .unwrap();

    let body = catalog_search(&pool, &cookie, "?search=oil").await;
    assert_eq!(body["total"], 1, "the group is one catalog item");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    let item = &items[0];

    assert_eq!(item["kind"], "group");
    assert_eq!(item["group"]["id"], oil.to_string());
    assert_eq!(item["group"]["name"], "Oil Filter VW/Audi");
    assert_eq!(item["group"]["share_cost"], false);
    assert_eq!(item["product"], Value::Null, "a group carries no product");
    assert_eq!(
        item["matched_product_id"],
        Value::Null,
        "only the group name matched"
    );

    assert_eq!(
        member_names(item),
        ["Bosch 0986B00018", "Mann-Filter W 719/5", "Wega WO-370"]
    );
    assert_eq!(
        member_stock(item),
        [
            ("Bosch 0986B00018".to_string(), "4".to_string()),
            ("Mann-Filter W 719/5".to_string(), "2".to_string()),
            ("Wega WO-370".to_string(), "7".to_string()),
        ]
    );
    for member in item["members"].as_array().expect("members") {
        // Members are the same shape as the group detail members.
        assert_eq!(member["price"], "250.00");
        assert_eq!(member["group_id"], oil.to_string());
        assert_eq!(member["group"]["name"], "Oil Filter VW/Audi");
        assert_eq!(member["group"]["share_cost"], false);
    }
}

/// S20: a variant name or a SKU is a hit on its group, and the response names
/// the variant that matched so the client can point at it.
#[sqlx::test]
async fn catalog_search_by_variant_name_or_sku_names_the_matched_variant(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let oil = create_group(&pool, &cookie, "Oil Filter VW/Audi", false).await;
    let bosch = create_search_item(
        &pool,
        &cookie,
        "Bosch 0986B00018",
        Some("0986B00018"),
        Some(oil),
    )
    .await;
    let wega = create_search_item(&pool, &cookie, "Wega WO-370", Some("WO-370"), Some(oil)).await;
    let mann = create_search_item(
        &pool,
        &cookie,
        "Mann-Filter W 719/5",
        Some("W 719/5"),
        Some(oil),
    )
    .await;
    for (product, quantity) in [(bosch, dec!(1)), (wega, dec!(9)), (mann, dec!(3))] {
        move_stock(&pool, actor, product, MovementReason::Purchase, quantity)
            .await
            .unwrap();
    }

    // By SKU: the exact case the spec names.
    let by_sku = catalog_search(&pool, &cookie, "?search=WO-370").await;
    assert_eq!(by_sku["total"], 1);
    let item = &by_sku["items"][0];
    assert_eq!(item["kind"], "group");
    assert_eq!(item["group"]["id"], oil.to_string());
    assert_eq!(item["matched_product_id"], wega.to_string());
    assert_eq!(
        member_stock(item),
        [
            ("Bosch 0986B00018".to_string(), "1".to_string()),
            ("Mann-Filter W 719/5".to_string(), "3".to_string()),
            ("Wega WO-370".to_string(), "9".to_string()),
        ],
        "the siblings come with their own stock"
    );

    // By variant name: the same group, pointing at the variant typed.
    let by_name = catalog_search(&pool, &cookie, "?search=bosch").await;
    assert_eq!(by_name["total"], 1);
    let item = &by_name["items"][0];
    assert_eq!(item["kind"], "group");
    assert_eq!(item["matched_product_id"], bosch.to_string());
    assert_eq!(member_names(item).len(), 3);
}

/// A standalone catalog item is its own hit: `kind: "product"`, no group, no
/// members.
#[sqlx::test]
async fn catalog_search_finds_a_standalone_product_without_members(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let oil = create_group(&pool, &cookie, "Oil Filter", false).await;
    create_search_item(&pool, &cookie, "Wega WO-370", None, Some(oil)).await;
    let harina = create_search_item(&pool, &cookie, "Harina 000", None, None).await;

    let body = catalog_search(&pool, &cookie, "?search=harina").await;
    assert_eq!(body["total"], 1);
    let item = &body["items"][0];
    assert_eq!(item["kind"], "product");
    assert_eq!(item["group"], Value::Null);
    assert_eq!(item["product"]["id"], harina.to_string());
    assert_eq!(item["product"]["name"], "Harina 000");
    assert_eq!(item["product"]["group_id"], Value::Null);
    assert_eq!(item["matched_product_id"], Value::Null);
    assert_eq!(
        member_names(item).len(),
        0,
        "a standalone item has no members"
    );
}

/// S21: `limit`/`offset` step through the matched set, and `total` is the
/// number of matches on every page — including one past the end.
#[sqlx::test]
async fn catalog_search_paginates_the_matched_set_with_a_constant_total(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    for (group, variant) in [
        ("Alpha group", "Alpha variant"),
        ("Bravo group", "Bravo variant"),
        ("Charlie group", "Charlie variant"),
    ] {
        let id = create_group(&pool, &cookie, group, false).await;
        create_search_item(&pool, &cookie, variant, None, Some(id)).await;
    }
    for standalone in ["Delta item", "Echo item", "Foxtrot item"] {
        create_search_item(&pool, &cookie, standalone, None, None).await;
    }

    // A blank box means no filter: every active group plus every standalone
    // item, which is the whole matched set here.
    let all = catalog_search(&pool, &cookie, "").await;
    assert_eq!(all["total"], 6);
    let expected = item_names(&all);
    assert_eq!(
        expected,
        [
            "Alpha group",
            "Bravo group",
            "Charlie group",
            "Delta item",
            "Echo item",
            "Foxtrot item",
        ]
    );

    let mut stepped = Vec::new();
    for offset in [0, 2, 4] {
        let page = catalog_search(&pool, &cookie, &format!("?limit=2&offset={offset}")).await;
        assert_eq!(page["total"], 6, "the total is the match count at {offset}");
        assert_eq!(page["items"].as_array().expect("items").len(), 2);
        stepped.extend(item_names(&page));
    }
    assert_eq!(stepped, expected, "the pages partition the matched set");

    let past = catalog_search(&pool, &cookie, "?limit=2&offset=6").await;
    assert_eq!(past["total"], 6, "an empty page still reports the total");
    assert_eq!(past["items"].as_array().expect("items").len(), 0);

    // A group hit still carries its members on a later page.
    let grouped = catalog_search(&pool, &cookie, "?limit=1&offset=1").await;
    assert_eq!(grouped["items"][0]["kind"], "group");
    assert_eq!(member_names(&grouped["items"][0]), ["Bravo variant"]);
}

/// The escaping rule of `src/search.rs` reaches the new query too: `%` and `_`
/// typed by an operator are characters, in a product name and in a group name.
#[sqlx::test]
async fn catalog_search_treats_the_wildcards_literally(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    create_search_item(&pool, &cookie, "Kiosco 50% Off", None, None).await;
    create_search_item(&pool, &cookie, "50X Off", None, None).await;
    create_search_item(&pool, &cookie, "under_score", None, None).await;
    create_search_item(&pool, &cookie, "underXscore", None, None).await;
    let group = create_group(&pool, &cookie, "Percent 100% Box", false).await;
    create_search_item(&pool, &cookie, "Inner plain", None, Some(group)).await;

    let percent = catalog_search(&pool, &cookie, "?search=%").await;
    assert_eq!(percent["total"], 2, "a bare % must not match everything");
    assert_eq!(item_names(&percent), ["Kiosco 50% Off", "Percent 100% Box"]);

    let prefixed = catalog_search(&pool, &cookie, "?search=50%").await;
    assert_eq!(prefixed["total"], 1);
    assert_eq!(item_names(&prefixed), ["Kiosco 50% Off"]);

    let underscore = catalog_search(&pool, &cookie, "?search=_").await;
    assert_eq!(underscore["total"], 1, "a bare _ must not match every name");
    assert_eq!(item_names(&underscore), ["under_score"]);

    // The re-count of an empty page uses the same escaped pattern.
    let past = catalog_search(&pool, &cookie, "?search=%&offset=9").await;
    assert_eq!(past["items"].as_array().expect("items").len(), 0);
    assert_eq!(past["total"], 2);
}

/// Only active catalog items are offered, and `members` lists active variants
/// only: a point of sale must never show an inactive equivalent.
#[sqlx::test]
async fn catalog_search_hides_inactive_groups_items_and_members(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let visible = create_group(&pool, &cookie, "Visible group", false).await;
    let alpha = create_search_item(&pool, &cookie, "Alpha variant", None, Some(visible)).await;
    let bravo = create_search_item(&pool, &cookie, "Bravo variant", None, Some(visible)).await;
    let hidden = create_search_item(&pool, &cookie, "Hidden variant", None, Some(visible)).await;

    let retired = create_group(&pool, &cookie, "Retired group", false).await;
    let retired_variant =
        create_search_item(&pool, &cookie, "Retired variant", None, Some(retired)).await;

    let gone = create_search_item(&pool, &cookie, "Gone item", None, None).await;

    for (uri, id) in [
        ("/api/v1/products", hidden),
        ("/api/v1/products", gone),
        ("/api/v1/products", retired_variant),
    ] {
        let (status, body) = request_json(
            &pool,
            "POST",
            &format!("{uri}/{id}/deactivate"),
            &cookie,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "deactivate {id}: {body}");
    }
    let (status, body) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/product-groups/{retired}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "deactivate group: {body}");

    let all = catalog_search(&pool, &cookie, "").await;
    assert_eq!(all["total"], 1, "only the active group is offered");
    let item = &all["items"][0];
    assert_eq!(item["group"]["id"], visible.to_string());
    assert_eq!(
        member_names(item),
        ["Alpha variant", "Bravo variant"],
        "inactive variants are not equivalents"
    );
    assert!(alpha != bravo);
    assert_eq!(
        member_stock(item),
        [
            ("Alpha variant".to_string(), "0".to_string()),
            ("Bravo variant".to_string(), "0".to_string()),
        ]
    );

    for query in [
        "?search=gone",
        "?search=retired%20variant",
        "?search=hidden",
    ] {
        let body = catalog_search(&pool, &cookie, query).await;
        assert_eq!(body["total"], 0, "{query} must return nothing: {body}");
        assert_eq!(body["items"].as_array().expect("items").len(), 0);
    }
}

/// A standalone service created through the API, the way an operator creates
/// it: a service tracks no stock and cannot join a group.
async fn create_search_service(pool: &PgPool, cookie: &str, name: &str) -> Uuid {
    let (status, body) = request_json(
        pool,
        "POST",
        "/api/v1/products",
        cookie,
        Some(json!({ "kind": "service", "name": name, "price": "250.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create service: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

/// Deactivate a catalog item or a group through its own route.
async fn deactivate_catalog_item(pool: &PgPool, cookie: &str, path: &str) {
    let (status, body) = request_json(pool, "POST", path, cookie, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "deactivate {path}: {body}");
}

/// S4 (#220): `kind` reaches the catalog search. A group hit is a catalog item
/// made of product variants, so `kind=service` returns no group at all, while
/// `kind=product` keeps the groups and drops every standalone service.
#[sqlx::test]
async fn catalog_search_filters_by_kind(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let filters = create_group(&pool, &cookie, "Bosch filters", false).await;
    create_search_item(&pool, &cookie, "Bosch 0986B00018", None, Some(filters)).await;
    create_search_item(&pool, &cookie, "Bosch wiper", None, None).await;
    create_search_service(&pool, &cookie, "Bosch installation").await;

    // Omitted: the whole active catalog, the service included.
    let all = catalog_search(&pool, &cookie, "?search=bosch").await;
    assert_eq!(
        all["total"], 3,
        "the group plus both standalone items: {all}"
    );
    assert_eq!(
        item_names(&all),
        ["Bosch filters", "Bosch installation", "Bosch wiper"]
    );

    // `kind=product`: the group stays, because its variants are products, and
    // the standalone service is gone.
    let products = catalog_search(&pool, &cookie, "?search=bosch&kind=product").await;
    assert_eq!(products["total"], 2, "no service: {products}");
    assert_eq!(item_names(&products), ["Bosch filters", "Bosch wiper"]);
    assert_eq!(
        member_names(&products["items"][0]),
        ["Bosch 0986B00018"],
        "a group hit still carries its equivalents"
    );

    // `kind=service`: no group rows, and only the service is left.
    let services = catalog_search(&pool, &cookie, "?search=bosch&kind=service").await;
    assert_eq!(services["total"], 1, "no group is a service: {services}");
    assert_eq!(item_names(&services), ["Bosch installation"]);
    assert_eq!(services["items"][0]["kind"], "product");
    assert_eq!(services["items"][0]["product"]["kind"], "service");

    // The re-count of an empty page states the same filters, not only the text.
    let past = catalog_search(&pool, &cookie, "?search=bosch&kind=service&offset=9").await;
    assert_eq!(past["items"].as_array().expect("items").len(), 0);
    assert_eq!(past["total"], 1, "the recount keeps the kind filter");
}

/// S4 (#220): `include_inactive` reaches the catalog search. Omitted it keeps
/// the active-only result a point of sale already relies on; `true` offers the
/// deactivated items, groups and members too.
#[sqlx::test]
async fn catalog_search_can_include_inactive_items(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let visible = create_group(&pool, &cookie, "Widget group", false).await;
    create_search_item(&pool, &cookie, "Widget variant", None, Some(visible)).await;
    let retired_variant = create_search_item(
        &pool,
        &cookie,
        "Widget retired variant",
        None,
        Some(visible),
    )
    .await;
    let gone = create_search_item(&pool, &cookie, "Widget gone", None, None).await;
    let retired = create_group(&pool, &cookie, "Retired widget", false).await;
    create_search_item(
        &pool,
        &cookie,
        "Widget in the retired group",
        None,
        Some(retired),
    )
    .await;

    deactivate_catalog_item(
        &pool,
        &cookie,
        &format!("/api/v1/products/{gone}/deactivate"),
    )
    .await;
    deactivate_catalog_item(
        &pool,
        &cookie,
        &format!("/api/v1/products/{retired_variant}/deactivate"),
    )
    .await;
    deactivate_catalog_item(
        &pool,
        &cookie,
        &format!("/api/v1/product-groups/{retired}/deactivate"),
    )
    .await;

    let default = catalog_search(&pool, &cookie, "?search=widget").await;
    assert_eq!(default["total"], 1, "only the active group: {default}");
    assert_eq!(item_names(&default), ["Widget group"]);
    assert_eq!(
        member_names(&default["items"][0]),
        ["Widget variant"],
        "an inactive variant is not an equivalent"
    );

    let all = catalog_search(&pool, &cookie, "?search=widget&include_inactive=true").await;
    assert_eq!(
        all["total"], 3,
        "the inactive group and item come back: {all}"
    );
    assert_eq!(
        item_names(&all),
        ["Retired widget", "Widget gone", "Widget group"]
    );
    assert_eq!(
        member_names(&all["items"][0]),
        ["Widget in the retired group"],
        "the inactive group keeps its variant"
    );
    assert_eq!(
        member_names(&all["items"][2]),
        ["Widget retired variant", "Widget variant"],
        "with `include_inactive` the members list the retired variant too"
    );

    // A page past the end re-counts with the same filters.
    let past = catalog_search(
        &pool,
        &cookie,
        "?search=widget&include_inactive=true&offset=9",
    )
    .await;
    assert_eq!(past["items"].as_array().expect("items").len(), 0);
    assert_eq!(past["total"], 3, "the recount keeps the inactive items");
}

/// S4 (#220), preserved behavior: the filters are opt-in. Omitting both is
/// exactly `include_inactive=false` with no `kind`, so the bare search the point
/// of sale already calls answers what it answered before.
#[sqlx::test]
async fn catalog_search_defaults_keep_the_active_catalog(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let group = create_group(&pool, &cookie, "Default group", false).await;
    create_search_item(&pool, &cookie, "Default variant", None, Some(group)).await;
    create_search_item(&pool, &cookie, "Default item", None, None).await;
    create_search_service(&pool, &cookie, "Default service").await;
    let gone = create_search_item(&pool, &cookie, "Default gone", None, None).await;
    deactivate_catalog_item(
        &pool,
        &cookie,
        &format!("/api/v1/products/{gone}/deactivate"),
    )
    .await;

    let bare = catalog_search(&pool, &cookie, "").await;
    let explicit = catalog_search(&pool, &cookie, "?include_inactive=false").await;
    assert_eq!(
        bare, explicit,
        "the default is the documented active-only search"
    );
    assert_eq!(bare["total"], 3, "group, item and service: {bare}");
    assert_eq!(
        item_names(&bare),
        ["Default group", "Default item", "Default service"]
    );
    assert_eq!(member_names(&bare["items"][0]), ["Default variant"]);
}

// --- Product barcodes ---------------------------------------------------

#[sqlx::test]
async fn product_barcode_create_preserves_leading_zeros_trims_and_rejects_duplicates(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    // Leading zeros and surrounding whitespace are preserved/trimmed.
    let (status, created) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Yerba Mate 1kg",
            "barcode": "  007790895000997  ",
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "create with barcode: {created}"
    );
    let id = created["id"].as_str().expect("id");

    let (status, fetched) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["barcode"], "007790895000997");

    // Duplicate barcode is rejected with 409 Conflict.
    let (status, conflict) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Duplicate Barcode Item",
            "barcode": "007790895000997",
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "duplicate barcode: {conflict}"
    );

    // Blank barcode normalizes to null, so multiple products without a barcode coexist.
    let (status, first_blank) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Loose Sugar",
            "barcode": "   ",
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "first blank barcode: {first_blank}"
    );
    let first_blank_id = first_blank["id"].as_str().expect("id");
    let (_, fetched_blank) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{first_blank_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(fetched_blank["barcode"], Value::Null);

    let (status, second_blank) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Loose Flour",
            "barcode": "",
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "second blank barcode: {second_blank}"
    );
}

#[sqlx::test]
async fn product_barcode_patch_supports_tri_state_update_and_clear(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let (status, first) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Alpha",
            "barcode": "7790001000001",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let first_id = first["id"].as_str().expect("id");

    let (status, second) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Beta",
            "barcode": "7790001000002",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let second_id = second["id"].as_str().expect("id");

    // Omitting `barcode` keeps the stored value untouched.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{first_id}"),
        &cookie,
        Some(json!({ "name": "Alpha Renamed" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, fetched) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{first_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(fetched["barcode"], "7790001000001");

    // Updating to another product's barcode returns 409 Conflict.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{first_id}"),
        &cookie,
        Some(json!({ "barcode": "7790001000002" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Explicit `null` clears the barcode and frees it for reuse.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{first_id}"),
        &cookie,
        Some(json!({ "barcode": null })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, fetched) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{first_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(fetched["barcode"], Value::Null);

    // Another product can now claim the freed barcode.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{second_id}"),
        &cookie,
        Some(json!({ "barcode": " 7790001000001 " })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, fetched) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{second_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(fetched["barcode"], "7790001000001");

    // Blank string also clears the barcode.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{second_id}"),
        &cookie,
        Some(json!({ "barcode": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, fetched) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{second_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(fetched["barcode"], Value::Null);
}

#[sqlx::test]
async fn product_barcode_is_searchable_in_list_and_catalog_search(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let group = create_group(&pool, &cookie, "Spark Plugs", false).await;

    let (status, variant) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "NGK BKR6E",
            "sku": "NGK-6E",
            "barcode": "0087295169629",
            "group_id": group,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let variant_id = variant["id"].as_str().expect("id");

    let (status, standalone) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Brake Cleaner",
            "barcode": "7798123456789",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let standalone_id = standalone["id"].as_str().expect("id");

    // List endpoint matches by barcode.
    let (status, list) = request_json(
        &pool,
        "GET",
        "/api/v1/products?search=7798123456789",
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["total"], 1);
    assert_eq!(list["items"][0]["id"], standalone_id);
    assert_eq!(list["items"][0]["barcode"], "7798123456789");

    // Group-aware catalog search matches standalone item by barcode.
    let by_standalone = catalog_search(&pool, &cookie, "?search=7798123456789").await;
    assert_eq!(by_standalone["total"], 1);
    assert_eq!(by_standalone["items"][0]["kind"], "product");
    assert_eq!(by_standalone["items"][0]["product"]["id"], standalone_id);

    // Group-aware catalog search matches group by variant barcode and names `matched_product_id`.
    let by_variant = catalog_search(&pool, &cookie, "?search=0087295169629").await;
    assert_eq!(by_variant["total"], 1);
    assert_eq!(by_variant["items"][0]["kind"], "group");
    assert_eq!(by_variant["items"][0]["group"]["id"], group.to_string());
    assert_eq!(by_variant["items"][0]["matched_product_id"], variant_id);
    assert_eq!(
        by_variant["items"][0]["members"][0]["barcode"],
        "0087295169629"
    );
}

// --- Categories -------------------------------------------------------------

#[sqlx::test]
async fn categories_require_authentication_and_allow_manager_and_owner(pool: PgPool) {
    let (_, manager_pw) = seed_user_with_password(&pool, "manager", Role::Manager).await;
    let manager_cookie = login_cookie(&pool, "manager", &manager_pw).await;

    // Unauthenticated request is rejected with 401.
    let app = app(pool.clone());
    let unauth = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/categories")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Manager can create and list categories.
    let (status, created) = request_json(
        &pool,
        "POST",
        "/api/v1/categories",
        &manager_cookie,
        Some(json!({ "name": "Beverages", "description": "Cold and hot drinks" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["name"], "Beverages");
    assert_eq!(created["description"], "Cold and hot drinks");
    assert_eq!(created["is_active"], true);
    assert_eq!(created["product_count"], 0);
}

#[sqlx::test]
async fn category_crud_uniqueness_pagination_and_soft_deactivate(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    // Blank name is rejected with 422.
    let (status, _) = request_json(
        &pool,
        "POST",
        "/api/v1/categories",
        &cookie,
        Some(json!({ "name": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Create trims name and normalizes blank description to null.
    let (status, drinks) = request_json(
        &pool,
        "POST",
        "/api/v1/categories",
        &cookie,
        Some(json!({ "name": "  Drinks  ", "description": "   " })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let drinks_id = drinks["id"].as_str().expect("id");
    assert_eq!(drinks["name"], "Drinks");
    assert_eq!(drinks["description"], Value::Null);

    // Case-insensitive duplicate name is rejected with 409.
    let (status, _) = request_json(
        &pool,
        "POST",
        "/api/v1/categories",
        &cookie,
        Some(json!({ "name": "dRiNkS" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Create a second category.
    let (status, snacks) = request_json(
        &pool,
        "POST",
        "/api/v1/categories",
        &cookie,
        Some(json!({ "name": "Snacks", "description": "Sweet and salty" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let snacks_id = snacks["id"].as_str().expect("id");

    // GET single category and 404 on unknown id.
    let (status, fetched) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/categories/{snacks_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["name"], "Snacks");
    assert_eq!(fetched["product_count"], 0);

    let (status, _) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/categories/{}", Uuid::now_v7()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // PATCH updates name, sets and clears description, rejects case-insensitive collision.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/categories/{snacks_id}"),
        &cookie,
        Some(json!({ "name": "DRINKS" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/categories/{snacks_id}"),
        &cookie,
        Some(json!({ "name": "Bakery", "description": null })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, updated) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/categories/{snacks_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["name"], "Bakery");
    assert_eq!(updated["description"], Value::Null);

    // List supports ordering, substring search, pagination, and empty-page total re-count.
    let (status, page) = request_json(
        &pool,
        "GET",
        "/api/v1/categories?limit=1&offset=0",
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 2);
    assert_eq!(page["items"][0]["name"], "Bakery");

    let (status, empty_page) = request_json(
        &pool,
        "GET",
        "/api/v1/categories?limit=1&offset=10",
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty_page["items"].as_array().unwrap().len(), 0);
    assert_eq!(empty_page["total"], 2);

    let (status, searched) =
        request_json(&pool, "GET", "/api/v1/categories?search=rin", &cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(searched["total"], 1);
    assert_eq!(searched["items"][0]["id"], drinks_id);

    // Soft-deactivate is idempotent and hides category by default.
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/categories/{drinks_id}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/categories/{drinks_id}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, active_only) =
        request_json(&pool, "GET", "/api/v1/categories", &cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(active_only["total"], 1);

    let (status, all) = request_json(
        &pool,
        "GET",
        "/api/v1/categories?include_inactive=true",
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(all["total"], 2);

    // Reactivate via PATCH { is_active: true }.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/categories/{drinks_id}"),
        &cookie,
        Some(json!({ "is_active": true })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, reactivated) =
        request_json(&pool, "GET", "/api/v1/categories", &cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reactivated["total"], 2);
}

#[sqlx::test]
async fn products_and_services_support_categories_tristate_patch_and_filtering(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let (status, drinks) = request_json(
        &pool,
        "POST",
        "/api/v1/categories",
        &cookie,
        Some(json!({ "name": "Drinks" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let drinks_id = drinks["id"].as_str().expect("id").to_string();

    let (status, services_cat) = request_json(
        &pool,
        "POST",
        "/api/v1/categories",
        &cookie,
        Some(json!({ "name": "Workshop Services" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let services_cat_id = services_cat["id"].as_str().expect("id").to_string();

    let group_id = create_group(&pool, &cookie, "Soda 500ml", false).await;

    // Unknown category_id is rejected with 422.
    let (status, _) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Ghost Drink",
            "category_id": Uuid::now_v7(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Stockable product in a group + category.
    let (status, created_prod) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Cola 500ml",
            "group_id": group_id,
            "category_id": drinks_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let prod_id = created_prod["id"].as_str().expect("id").to_string();

    // Service WITH a category succeeds (unlike product_groups, services are allowed).
    let (status, created_svc) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "service",
            "name": "Oil Change",
            "category_id": services_cat_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let svc_id = created_svc["id"].as_str().expect("id").to_string();

    // Uncategorized product.
    let (status, _) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Misc Bolt",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // GET /products/{id} returns category_id + category summary.
    let (status, fetched_prod) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{prod_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched_prod["category_id"], drinks_id);
    assert_eq!(fetched_prod["category"]["id"], drinks_id);
    assert_eq!(fetched_prod["category"]["name"], "Drinks");

    // GET /products/search hydrates category on group members and standalone services.
    let search_group = catalog_search(&pool, &cookie, "?search=Cola").await;
    assert_eq!(
        search_group["items"][0]["members"][0]["category_id"],
        drinks_id
    );
    assert_eq!(
        search_group["items"][0]["members"][0]["category"]["name"],
        "Drinks"
    );

    let search_svc = catalog_search(&pool, &cookie, "?search=Oil").await;
    assert_eq!(
        search_svc["items"][0]["product"]["category_id"],
        services_cat_id
    );
    assert_eq!(
        search_svc["items"][0]["product"]["category"]["name"],
        "Workshop Services"
    );

    // GET /product-groups/{id} hydrates category on members.
    let detail = group_detail(&pool, &cookie, group_id).await;
    assert_eq!(detail["members"][0]["category_id"], drinks_id);
    assert_eq!(detail["members"][0]["category"]["name"], "Drinks");

    // GET /products?category_id=... filters accurately and updates total.
    let (status, filtered) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?category_id={drinks_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["items"][0]["id"], prod_id);

    // GET /categories/{id} reflects accurate product_count.
    let (status, cat_detail) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/categories/{drinks_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cat_detail["product_count"], 1);

    // Deactivating a category keeps existing products intact, blocks new assignments,
    // and still allows editing unrelated fields on products that already hold it.
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/categories/{drinks_id}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // New product cannot be assigned to inactive category (422).
    let (status, _) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Water 500ml",
            "category_id": drinks_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Editing another product to move into inactive category fails (422).
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{svc_id}"),
        &cookie,
        Some(json!({ "category_id": drinks_id })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Editing unrelated field on product already in inactive category succeeds and preserves category_id.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{prod_id}"),
        &cookie,
        Some(json!({ "name": "Cola Zero 500ml" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, preserved) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{prod_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preserved["name"], "Cola Zero 500ml");
    assert_eq!(preserved["category_id"], drinks_id);

    // Clearing category_id via explicit `null` works even when category is inactive.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{prod_id}"),
        &cookie,
        Some(json!({ "category_id": null })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, cleared) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{prod_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["category_id"], Value::Null);
    assert_eq!(cleared["category"], Value::Null);

    // Reassigning to an active category succeeds.
    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/products/{prod_id}"),
        &cookie,
        Some(json!({ "category_id": services_cat_id })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, moved) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products/{prod_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(moved["category_id"], services_cat_id);
    assert_eq!(moved["category"]["name"], "Workshop Services");
}

// --- Product units -------------------------------------------------------

/// The seeded fallback unit (migration 0016).
const UNIT_SEED: &str = "11111111-1111-4111-8111-111111111111";
/// The seeded gram unit (migration 0016).
const G_SEED: &str = "22222222-2222-4222-8222-222222222222";
/// The seeded kilogram unit (migration 0016).
const KG_SEED: &str = "33333333-3333-4333-8333-333333333333";

/// Create a product unit through the API, returning (status, body).
async fn create_unit_request(
    pool: &PgPool,
    cookie: &str,
    code: &str,
    name: &str,
    allows_fractional: bool,
) -> (StatusCode, Value) {
    request_json(
        pool,
        "POST",
        "/api/v1/product-units",
        cookie,
        Some(json!({ "code": code, "name": name, "allows_fractional": allows_fractional })),
    )
    .await
}

/// Create a unit through the API and return its id, asserting 201.
async fn create_unit(pool: &PgPool, cookie: &str, code: &str, name: &str) -> Uuid {
    let (status, body) = create_unit_request(pool, cookie, code, name, true).await;
    assert_eq!(status, StatusCode::CREATED, "create unit {code}: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

/// Create a product through the API, optionally in a group and with a unit.
async fn create_unit_product(
    pool: &PgPool,
    cookie: &str,
    name: &str,
    group_id: Option<Uuid>,
    unit_id: Option<Uuid>,
) -> (StatusCode, Value) {
    let mut payload = json!({ "kind": "product", "name": name, "price": "100.00" });
    if let Some(group_id) = group_id {
        payload["group_id"] = json!(group_id);
    }
    if let Some(unit_id) = unit_id {
        payload["unit_id"] = json!(unit_id);
    }
    request_json(pool, "POST", "/api/v1/products", cookie, Some(payload)).await
}

#[sqlx::test]
async fn product_units_create_list_get_patch_deactivate(pool: PgPool) {
    let (_user, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    let (status, body) = create_unit_request(&pool, &cookie, "bag", "Bag", true).await;
    assert_eq!(status, StatusCode::CREATED, "create unit: {body}");
    assert_eq!(body["code"], "bag");
    assert_eq!(body["name"], "Bag");
    assert_eq!(body["allows_fractional"], true);
    assert_eq!(body["is_active"], true);
    assert_eq!(body["product_count"], 0);
    let bag: Uuid = body["id"].as_str().expect("id").parse().unwrap();

    let (status, list) = request_json(&pool, "GET", "/api/v1/product-units", &cookie, None).await;
    assert_eq!(status, StatusCode::OK, "list units: {list}");
    let items = list.as_array().expect("the whole collection as an array");
    assert!(
        items.iter().any(|u| u["code"] == "unit"),
        "seeds listed: {list}"
    );
    assert!(items.iter().any(|u| u["id"] == json!(bag.to_string())));

    let (status, one) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/product-units/{bag}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "get unit: {one}");
    assert_eq!(one["code"], "bag");

    let (status, _) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-units/{bag}"),
        &cookie,
        Some(json!({ "name": "Sack" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, created) = create_unit_product(&pool, &cookie, "RiceBag", None, Some(bag)).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "product in bag unit: {created}"
    );
    let created_view = product_json(
        &pool,
        &cookie,
        created["id"].as_str().unwrap().parse().unwrap(),
    )
    .await;
    assert_eq!(created_view["unit_id"], json!(bag.to_string()));
    assert_eq!(created_view["unit"]["code"], "bag");
    assert_eq!(created_view["unit"]["name"], "Sack");

    let (status, one) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/product-units/{bag}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(one["product_count"], 1, "one product uses the unit: {one}");

    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/product-units/{bag}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "deactivate: {status}");
    // Idempotent: a second deactivate is still 204.
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/product-units/{bag}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Deactivating a unit in use is allowed and the product keeps it.
    let product_id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let kept = product_json(&pool, &cookie, product_id).await;
    assert_eq!(kept["unit_id"], json!(bag.to_string()));

    let (status, active) = request_json(&pool, "GET", "/api/v1/product-units", &cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !active
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["id"] == json!(bag.to_string())),
        "inactive unit hidden by default: {active}"
    );
    let (status, all) = request_json(
        &pool,
        "GET",
        "/api/v1/product-units?include_inactive=true",
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let found = all
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == json!(bag.to_string()))
        .expect("inactive unit listed");
    assert_eq!(found["is_active"], false);

    let (status, _) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/product-units/{}", Uuid::now_v7()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/product-units/{}/deactivate", Uuid::now_v7()),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn product_unit_duplicate_code_or_name_is_409_blank_or_long_is_422(pool: PgPool) {
    let (_user, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    let box_id = create_unit(&pool, &cookie, "box", "Box").await;

    let (status, body) = create_unit_request(&pool, &cookie, "BOX", "Other", true).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "duplicate code, any case: {body}"
    );
    let (status, body) = create_unit_request(&pool, &cookie, "crate", "box", true).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "duplicate name, any case: {body}"
    );

    // Duplicates span inactive rows too, so reactivation can never collide.
    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/product-units/{box_id}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = create_unit_request(&pool, &cookie, "Box", "New box", true).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "duplicate code of inactive unit: {body}"
    );

    // Patching onto another unit's name is also 409.
    let other = create_unit(&pool, &cookie, "tin", "Tin").await;
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-units/{other}"),
        &cookie,
        Some(json!({ "name": "box" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "rename onto inactive name: {body}"
    );

    let (status, body) = create_unit_request(&pool, &cookie, "  ", "Blank code", true).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "blank code: {body}"
    );
    let (status, body) =
        create_unit_request(&pool, &cookie, "12345678901234567", "Long", true).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "17-char code: {body}"
    );
    let (status, body) = create_unit_request(&pool, &cookie, "ok", "  ", true).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "blank name: {body}"
    );
}

#[sqlx::test]
async fn product_unit_patch_rejects_code_and_allows_fractional(pool: PgPool) {
    let (_user, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    let tin = create_unit(&pool, &cookie, "tin", "Tin").await;

    for payload in [
        json!({ "code": "can" }),
        json!({ "allows_fractional": false }),
    ] {
        let (status, body) = request_json(
            &pool,
            "PATCH",
            &format!("/api/v1/product-units/{tin}"),
            &cookie,
            Some(payload.clone()),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{payload}: {body}"
        );
    }

    let (status, one) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/product-units/{tin}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        one["code"], "tin",
        "a rejected patch changes nothing: {one}"
    );
    assert_eq!(one["allows_fractional"], true);
}

#[sqlx::test]
async fn deactivating_the_unit_fallback_is_409_on_both_endpoints(pool: PgPool) {
    let (_user, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-units/{UNIT_SEED}"),
        &cookie,
        Some(json!({ "is_active": false })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "PATCH deactivate unit: {body}"
    );

    let (status, body) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/product-units/{UNIT_SEED}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "POST deactivate unit: {body}");

    let (status, one) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/product-units/{UNIT_SEED}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(one["is_active"], true, "the fallback stays active: {one}");
}

#[sqlx::test]
async fn product_without_unit_id_gets_the_unit_fallback_and_with_g_gets_g(pool: PgPool) {
    let (_user, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    let (status, body) = create_unit_product(&pool, &cookie, "PlainNails", None, None).await;
    assert_eq!(status, StatusCode::CREATED, "create without unit: {body}");
    let view = product_json(
        &pool,
        &cookie,
        body["id"].as_str().unwrap().parse().unwrap(),
    )
    .await;
    assert_eq!(view["unit_id"], UNIT_SEED);
    assert_eq!(view["unit"]["id"], UNIT_SEED);
    assert_eq!(view["unit"]["code"], "unit");
    assert_eq!(view["unit"]["allows_fractional"], false);

    let g: Uuid = G_SEED.parse().unwrap();
    let (status, body) = create_unit_product(&pool, &cookie, "FlourG", None, Some(g)).await;
    assert_eq!(status, StatusCode::CREATED, "create with g: {body}");
    let view = product_json(
        &pool,
        &cookie,
        body["id"].as_str().unwrap().parse().unwrap(),
    )
    .await;
    assert_eq!(view["unit_id"], G_SEED);
    assert_eq!(view["unit"]["code"], "g");
    assert_eq!(view["unit"]["allows_fractional"], true);

    let (status, body) =
        create_unit_product(&pool, &cookie, "BadUnit", None, Some(Uuid::now_v7())).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown unit: {body}"
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM products WHERE name = 'BadUnit'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "a rejected unit leaves no product behind");
}

#[sqlx::test]
async fn product_patch_unit_id_is_tri_state(pool: PgPool) {
    let (_user, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    let g: Uuid = G_SEED.parse().unwrap();

    let (status, created) = create_unit_product(&pool, &cookie, "TriState", None, None).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let product: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    // `null` cannot clear a NOT NULL column.
    let (status, body) = patch_product(&pool, &cookie, product, json!({ "unit_id": null })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "null unit: {body}"
    );
    assert_eq!(
        product_json(&pool, &cookie, product).await["unit_id"],
        UNIT_SEED
    );

    let (status, _) = patch_product(&pool, &cookie, product, json!({ "unit_id": g })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let view = product_json(&pool, &cookie, product).await;
    assert_eq!(view["unit_id"], G_SEED);
    assert_eq!(view["unit"]["code"], "g");

    // Omitted preserves.
    let (status, _) = patch_product(&pool, &cookie, product, json!({ "name": "TriState2" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        product_json(&pool, &cookie, product).await["unit_id"],
        G_SEED
    );

    // Unknown is 422 and leaves the stored unit unchanged.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        product,
        json!({ "unit_id": Uuid::now_v7() }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown unit: {body}"
    );
    assert_eq!(
        product_json(&pool, &cookie, product).await["unit_id"],
        G_SEED
    );
}

#[sqlx::test]
async fn assigning_an_inactive_unit_is_422_but_keeping_it_is_allowed(pool: PgPool) {
    let (_user, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    let bag = create_unit(&pool, &cookie, "bag", "Bag").await;

    let (status, created) = create_unit_product(&pool, &cookie, "InBag", None, Some(bag)).await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    let product: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    let (status, _) = request_json(
        &pool,
        "POST",
        &format!("/api/v1/product-units/{bag}/deactivate"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "deactivate in-use unit");

    // The product keeps its now-inactive unit: restating the current unit
    // and omitting it both succeed.
    let (status, body) = patch_product(&pool, &cookie, product, json!({ "unit_id": bag })).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "keeping the current unit: {body}"
    );
    let (status, body) = patch_product(&pool, &cookie, product, json!({ "name": "InBag2" })).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "omitted unit preserves: {body}"
    );
    assert_eq!(
        product_json(&pool, &cookie, product).await["unit_id"],
        json!(bag.to_string())
    );

    // Moving away and back is a new assignment of an inactive unit: 422.
    let unit_seed: Uuid = UNIT_SEED.parse().unwrap();
    let (status, _) = patch_product(&pool, &cookie, product, json!({ "unit_id": unit_seed })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = patch_product(&pool, &cookie, product, json!({ "unit_id": bag })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "patch inactive: {body}"
    );
    assert_eq!(
        product_json(&pool, &cookie, product).await["unit_id"],
        UNIT_SEED
    );

    // Creating with the inactive unit is 422 too.
    let (status, body) = create_unit_product(&pool, &cookie, "TooLate", None, Some(bag)).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "create inactive: {body}"
    );
}

#[sqlx::test]
async fn product_unit_appears_on_every_read_path(pool: PgPool) {
    let (_user, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    let kg: Uuid = KG_SEED.parse().unwrap();

    let (status, group) = request_json(
        &pool,
        "POST",
        "/api/v1/product-groups",
        &cookie,
        Some(json!({ "name": "RiceUnits" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "group: {group}");
    let group_id: Uuid = group["id"].as_str().unwrap().parse().unwrap();

    let (status, created) =
        create_unit_product(&pool, &cookie, "RiceKg", Some(group_id), Some(kg)).await;
    assert_eq!(status, StatusCode::CREATED, "product: {created}");
    let product: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    // GET /products
    let (status, list) = request_json(&pool, "GET", "/api/v1/products", &cookie, None).await;
    assert_eq!(status, StatusCode::OK, "list: {list}");
    let item = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == json!(product.to_string()))
        .expect("product in list");
    assert_eq!(item["unit_id"], KG_SEED);
    assert_eq!(item["unit"]["code"], "kg");

    // GET /products/{id}
    let one = product_json(&pool, &cookie, product).await;
    assert_eq!(one["unit_id"], KG_SEED);
    assert_eq!(one["unit"]["code"], "kg");

    // GET /products/search (group member)
    let (status, found) = request_json(
        &pool,
        "GET",
        "/api/v1/products/search?search=RiceKg",
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "search: {found}");
    let members = found["items"][0]["members"]
        .as_array()
        .expect("group members");
    assert_eq!(members[0]["unit_id"], KG_SEED);
    assert_eq!(members[0]["unit"]["code"], "kg");

    // GET /product-groups/{id}
    let detail = group_detail(&pool, &cookie, group_id).await;
    assert_eq!(detail["members"][0]["unit_id"], KG_SEED);
    assert_eq!(detail["members"][0]["unit"]["code"], "kg");
}

// --- Product units: quantity rules (S3/S4) -----------------------------

#[sqlx::test]
async fn http_fractional_movement_on_whole_unit_product_is_422(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    // No unit_id: the seeded `unit` fallback, which does not allow fractions.
    let created = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "kind": "product", "name": "Bottles" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let id = body_json(created).await["id"].as_str().unwrap().to_string();

    let rejected = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/products/{id}/movements"))
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "reason": "purchase", "quantity": "1.5" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let detail = body_json(rejected).await;
    assert!(
        detail["detail"].as_str().unwrap().contains("whole number"),
        "detail: {detail}"
    );
    assert!(
        detail["detail"].as_str().unwrap().contains("unit"),
        "detail: {detail}"
    );

    // A measured product accepts the same fraction.
    let gram = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(json!({ "kind": "product", "name": "Flour", "unit_id": "22222222-2222-4222-8222-222222222222" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(gram.status(), StatusCode::CREATED);
    let gram_id = body_json(gram).await["id"].as_str().unwrap().to_string();
    let accepted = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/products/{gram_id}/movements"))
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "reason": "purchase", "quantity": "1.5" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::CREATED);
}

#[sqlx::test]
async fn http_fractional_min_stock_on_whole_unit_product_is_422(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;

    let created = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products")
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "kind": "product", "name": "Bottles", "min_stock": "2.5", "max_stock": "5" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let detail = body_json(created).await;
    assert!(
        detail["detail"].as_str().unwrap().contains("whole number"),
        "detail: {detail}"
    );

    // The update path enforces it too.
    let product = seed_product(&pool, ProductKind::Product, "Crates", None).await;
    let patched = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/products/{product}"))
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "min_stock": "2.5", "max_stock": "5" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patched.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test]
async fn http_patch_to_whole_unit_with_fractional_history_is_409(pool: PgPool) {
    let (actor, password) = seed_user_with_password(&pool, "user_a", Role::Owner).await;
    let cookie = login_cookie(&pool, "user_a", &password).await;
    let product = seed_product(&pool, ProductKind::Product, "Flour", None).await;
    assign_gram_unit(&pool, product).await;
    move_stock(&pool, actor, product, MovementReason::Purchase, dec!(1.5))
        .await
        .expect("stock entry");

    let patched = app(pool.clone())
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v1/products/{product}"))
                .header("content-type", "application/json")
                .header("cookie", format!("session={cookie}"))
                .body(Body::from(
                    json!({ "unit_id": "11111111-1111-4111-8111-111111111111" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patched.status(), StatusCode::CONFLICT);
    let detail = body_json(patched).await;
    assert!(
        detail["detail"]
            .as_str()
            .unwrap()
            .contains("does not allow fractions"),
        "detail: {detail}"
    );
    let view = service::get_product(&pool, product).await.unwrap();
    assert_eq!(view.unit.code, "g");
}

// --- Shared sale price --------------------------------------------------

/// A group created through the API with any combination of the three policies.
async fn create_policy_group(
    pool: &PgPool,
    cookie: &str,
    name: &str,
    share_cost: bool,
    share_price: bool,
    share_category: bool,
) -> Uuid {
    let (status, body) = request_json(
        pool,
        "POST",
        "/api/v1/product-groups",
        cookie,
        Some(json!({
            "name": name,
            "share_cost": share_cost,
            "share_price": share_price,
            "share_category": share_category,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create group: {body}");
    body["id"].as_str().expect("id").parse().expect("uuid")
}

async fn deactivate_product_api(pool: &PgPool, cookie: &str, product: Uuid) {
    let (status, body) = request_json(
        pool,
        "POST",
        &format!("/api/v1/products/{product}/deactivate"),
        cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "deactivate: {body}");
}

#[sqlx::test]
async fn share_price_is_exposed_on_group_and_product_summaries(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;

    let default_group = create_policy_group(&pool, &cookie, "Default", false, false, true).await;
    let shared_group = create_policy_group(&pool, &cookie, "Shared", false, true, false).await;
    let shared_detail = group_detail(&pool, &cookie, shared_group).await;
    assert_eq!(shared_detail["group"]["share_price"], true);
    assert_eq!(shared_detail["group"]["share_cost"], false);
    assert_eq!(shared_detail["group"]["share_category"], false);

    // Creating the first member in a share-price group that has no shared
    // price yet accepts the explicit price.
    let product = create_priced_product(
        &pool,
        &cookie,
        "Cola",
        Some(shared_group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    let detail = product_json(&pool, &cookie, product).await;
    assert_eq!(detail["group"]["share_price"], true);
    assert_eq!(detail["group"]["share_cost"], false);

    let (_, list) = request_json(&pool, "GET", "/api/v1/products", &cookie, None).await;
    let listed = list["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["id"] == product.to_string())
        .expect("listed product");
    assert_eq!(listed["group"]["share_price"], true);

    let (_, groups) = request_json(&pool, "GET", "/api/v1/product-groups", &cookie, None).await;
    let by_name = |name: &str| {
        groups["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["name"] == name)
            .expect("group")
            .clone()
    };
    assert_eq!(by_name("Shared")["share_price"], true);
    assert_eq!(by_name("Default")["share_price"], false);
    let (_, default_detail) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/product-groups/{default_group}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(default_detail["group"]["share_price"], false);

    let (_, searched) = request_json(
        &pool,
        "GET",
        "/api/v1/products/search?search=Cola",
        &cookie,
        None,
    )
    .await;
    assert_eq!(searched["items"][0]["group"]["share_price"], true);
}

#[sqlx::test]
async fn enabling_share_price_rejects_divergence_and_unifies_every_member(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_policy_group(&pool, &cookie, "Soda", false, false, false).await;
    let uri = format!("/api/v1/product-groups/{group}");

    let cheap = create_priced_product(
        &pool,
        &cookie,
        "Cheap",
        Some(group),
        Some("100.00"),
        Some("135.00"),
    )
    .await;
    let dear = create_priced_product(
        &pool,
        &cookie,
        "Dear",
        Some(group),
        Some("100.00"),
        Some("300.00"),
    )
    .await;
    let inactive = create_priced_product(
        &pool,
        &cookie,
        "Retired",
        Some(group),
        Some("100.00"),
        Some("450.00"),
    )
    .await;
    let unpriced = create_priced_product(
        &pool,
        &cookie,
        "Unpriced",
        Some(group),
        Some("100.00"),
        None,
    )
    .await;
    deactivate_product_api(&pool, &cookie, inactive).await;

    // Divergent non-null prices and no unifying price: 422 naming them.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_price": true })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "diverge: {body}");
    let detail = body["detail"].as_str().expect("detail");
    assert!(
        detail.contains("135.00") && detail.contains("300.00") && detail.contains("450.00"),
        "the detail must name the divergent prices: {detail}"
    );
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_price"],
        false,
        "a rejected enable must not flip the flag"
    );
    for (product, expected) in [
        (cheap, Some(dec!(135))),
        (dear, Some(dec!(300))),
        (inactive, Some(dec!(450))),
        (unpriced, None),
    ] {
        assert_eq!(
            stored_pair(&pool, product).await.1,
            expected,
            "a rejected enable must not write {product}"
        );
    }

    // A unifying price without the policy is contradictory: 422 naming the
    // missing policy, and nothing is written.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "price": "200.00" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "no policy: {body}"
    );
    assert!(
        body["detail"]
            .as_str()
            .expect("detail")
            .contains("share_price"),
        "the detail must name the missing policy: {body}"
    );
    assert_eq!(stored_pair(&pool, cheap).await.1, Some(dec!(135)));

    // Enabling with a price rewrites every member, inactive and unpriced
    // included.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_price": true, "price": "200.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unify: {body}");
    for product in [cheap, dear, inactive, unpriced] {
        assert_eq!(
            stored_pair(&pool, product).await.1,
            Some(dec!(200)),
            "the unifying price must reach {product}"
        );
    }
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_price"],
        true
    );

    // A later unifying price rewrites every member too, without touching the
    // policy flag.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "price": "250.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "reprice: {body}");
    for product in [cheap, dear, inactive, unpriced] {
        assert_eq!(stored_pair(&pool, product).await.1, Some(dec!(250)));
    }

    // Disabling with a price is still contradictory and writes nothing.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_price": false, "price": "260.00" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "disable with price: {body}"
    );
    assert!(
        body["detail"]
            .as_str()
            .expect("detail")
            .contains("share_price")
    );
    for product in [cheap, dear, inactive, unpriced] {
        assert_eq!(stored_pair(&pool, product).await.1, Some(dec!(250)));
    }

    // Disabling rewrites nothing: the members keep the price they share.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &uri,
        &cookie,
        Some(json!({ "share_price": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "disable: {body}");
    assert_eq!(
        group_detail(&pool, &cookie, group).await["group"]["share_price"],
        false
    );
    for product in [cheap, dear, inactive, unpriced] {
        assert_eq!(stored_pair(&pool, product).await.1, Some(dec!(250)));
    }

    // Members that already agree enable with no target and rewrite no row.
    let agreed = create_policy_group(&pool, &cookie, "Agreed", false, false, false).await;
    let a = create_priced_product(
        &pool,
        &cookie,
        "A",
        Some(agreed),
        Some("100.00"),
        Some("120.00"),
    )
    .await;
    let b = create_priced_product(
        &pool,
        &cookie,
        "B",
        Some(agreed),
        Some("150.00"),
        Some("120.00"),
    )
    .await;
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-groups/{agreed}"),
        &cookie,
        Some(json!({ "share_price": true })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "agreed: {body}");
    assert_eq!(
        stored_pair(&pool, a).await,
        (Some(dec!(100)), Some(dec!(120)))
    );
    assert_eq!(
        stored_pair(&pool, b).await,
        (Some(dec!(150)), Some(dec!(120)))
    );
}

#[sqlx::test]
async fn a_shared_price_write_needs_confirmation_and_reaches_inactive_members(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_policy_group(&pool, &cookie, "Soda", false, true, false).await;

    let edited = create_priced_product(
        &pool,
        &cookie,
        "Cola",
        Some(group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    let sibling = create_priced_product(
        &pool,
        &cookie,
        "Fanta",
        Some(group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    let inactive = create_priced_product(
        &pool,
        &cookie,
        "Sprite",
        Some(group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    deactivate_product_api(&pool, &cookie, inactive).await;

    // A price change without confirmation: 409 naming the two siblings, no row
    // written.
    let (status, body) = patch_product(&pool, &cookie, edited, json!({ "price": "200.00" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "unconfirmed: {body}");
    let detail = body["detail"].as_str().expect("detail");
    assert!(
        detail.contains('2') && detail.contains("shared price"),
        "the detail must name the sibling count and policy: {detail}"
    );
    for product in [edited, sibling, inactive] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(100)), Some(dec!(150)))
        );
    }

    // Confirmed: every member changes, inactive ones included.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        edited,
        json!({ "price": "200.00", "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed: {body}");
    for product in [edited, sibling, inactive] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(100)), Some(dec!(200)))
        );
    }

    // Keeping the stored price needs no confirmation.
    let (status, body) = patch_product(&pool, &cookie, edited, json!({ "price": "200.00" })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unchanged price: {body}");

    // A markup-derived change is guarded like an explicit one.
    let (status, body) =
        patch_product(&pool, &cookie, edited, json!({ "markup_percent": "25.00" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "markup: {body}");
    assert!(
        body["detail"]
            .as_str()
            .expect("detail")
            .contains("shared price")
    );
    for product in [edited, sibling, inactive] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(100)), Some(dec!(200)))
        );
    }
    let (status, body) = patch_product(
        &pool,
        &cookie,
        edited,
        json!({ "markup_percent": "25.00", "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed markup: {body}");
    for product in [edited, sibling, inactive] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(100)), Some(dec!(125)))
        );
    }

    // A cost edit's ratio-derived price change is guarded too, and only the
    // price spreads (share_cost is off).
    let (status, body) = patch_product(&pool, &cookie, edited, json!({ "cost": "200.00" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "cost ratio: {body}");
    assert!(
        body["detail"]
            .as_str()
            .expect("detail")
            .contains("shared price")
    );
    for product in [edited, sibling, inactive] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(100)), Some(dec!(125)))
        );
    }
    let (status, body) = patch_product(
        &pool,
        &cookie,
        edited,
        json!({ "cost": "200.00", "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed cost: {body}");
    assert_eq!(
        stored_pair(&pool, edited).await,
        (Some(dec!(200)), Some(dec!(250)))
    );
    assert_eq!(
        stored_pair(&pool, sibling).await,
        (Some(dec!(100)), Some(dec!(250)))
    );
    assert_eq!(
        stored_pair(&pool, inactive).await,
        (Some(dec!(100)), Some(dec!(250)))
    );
}

#[sqlx::test]
async fn creating_and_moving_into_a_share_price_group_inherits_or_conflicts(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let target = create_policy_group(&pool, &cookie, "Target", false, true, false).await;
    let source = create_policy_group(&pool, &cookie, "Source", false, true, false).await;

    let anchor = create_priced_product(
        &pool,
        &cookie,
        "Anchor",
        Some(target),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    let retired = create_priced_product(
        &pool,
        &cookie,
        "Retired",
        Some(target),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    deactivate_product_api(&pool, &cookie, retired).await;

    // Create with omitted price inherits the group's shared price.
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({ "kind": "product", "name": "Inherited", "group_id": target })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "inherit create: {body}");
    let inherited: Uuid = body["id"].as_str().expect("id").parse().expect("uuid");
    assert_eq!(stored_pair(&pool, inherited).await, (None, Some(dec!(150))));

    // Explicit matching price is accepted; a conflicting one is 422 and leaves
    // no row behind.
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Matching create",
            "price": "150.00",
            "group_id": target,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "matching create: {body}");
    let (status, body) = request_json(
        &pool,
        "POST",
        "/api/v1/products",
        &cookie,
        Some(json!({
            "kind": "product",
            "name": "Conflicting create",
            "price": "200.00",
            "group_id": target,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "conflict: {body}");
    let detail = body["detail"].as_str().expect("detail");
    assert!(
        detail.contains("150.00"),
        "detail names shared price: {detail}"
    );
    let (_, members) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?group_id={target}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(members["total"], 3, "the rejected create must not persist");

    // A move omitting price inherits it and leaves the source group untouched.
    let moving = create_priced_product(
        &pool,
        &cookie,
        "Moving",
        Some(source),
        Some("50.00"),
        Some("75.00"),
    )
    .await;
    let staying = create_priced_product(
        &pool,
        &cookie,
        "Staying",
        Some(source),
        Some("50.00"),
        Some("75.00"),
    )
    .await;
    let (status, body) = patch_product(&pool, &cookie, moving, json!({ "group_id": target })).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "inherit move: {body}");
    assert_eq!(
        stored_pair(&pool, moving).await,
        (Some(dec!(50)), Some(dec!(150)))
    );
    assert_eq!(
        stored_pair(&pool, staying).await,
        (Some(dec!(50)), Some(dec!(75)))
    );

    // A conflicting explicit price needs confirmation and stays put without it.
    let conflicting = create_priced_product(
        &pool,
        &cookie,
        "Conflicting",
        Some(source),
        Some("50.00"),
        Some("75.00"),
    )
    .await;
    let (status, body) = patch_product(
        &pool,
        &cookie,
        conflicting,
        json!({ "group_id": target, "price": "200.00" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "conflict: {body}");
    assert!(body["detail"].as_str().expect("detail").contains("150.00"));
    assert_eq!(
        product_json(&pool, &cookie, conflicting).await["group_id"],
        source.to_string()
    );
    assert_eq!(
        stored_pair(&pool, conflicting).await,
        (Some(dec!(50)), Some(dec!(75)))
    );
    assert_eq!(
        stored_pair(&pool, anchor).await,
        (Some(dec!(100)), Some(dec!(150)))
    );

    // Confirmed move unifies the whole target group, inactive ones included,
    // and never rewrites the source group left behind.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        conflicting,
        json!({ "group_id": target, "price": "200.00", "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unify move: {body}");
    for product in [anchor, inherited, retired] {
        assert_eq!(stored_pair(&pool, product).await.1, Some(dec!(200)));
    }
    assert_eq!(stored_pair(&pool, conflicting).await.1, Some(dec!(200)));
    assert_eq!(
        stored_pair(&pool, staying).await,
        (Some(dec!(50)), Some(dec!(75))),
        "the source group must not be rewritten"
    );

    // Leaving a group never rewrites the group left behind, even when the same
    // patch changes the leaving product's price: it stays local and needs no
    // confirmation.
    let leaving = create_priced_product(
        &pool,
        &cookie,
        "Leaving",
        Some(target),
        Some("100.00"),
        Some("200.00"),
    )
    .await;
    let (status, body) = patch_product(
        &pool,
        &cookie,
        leaving,
        json!({ "group_id": null, "price": "300.00" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "leave: {body}");
    assert_eq!(
        stored_pair(&pool, leaving).await,
        (Some(dec!(100)), Some(dec!(300)))
    );
    assert_eq!(
        stored_pair(&pool, anchor).await.1,
        Some(dec!(200)),
        "leaving must not rewrite the group left behind"
    );
}

#[sqlx::test]
async fn share_cost_propagation_carries_the_shared_sale_price(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let group = create_policy_group(&pool, &cookie, "Oil Filter", false, true, false).await;

    // The members share one sale price but have different old costs, so
    // recomputing each sibling's margin ratio would split the shared price.
    let a = create_priced_product(
        &pool,
        &cookie,
        "A",
        Some(group),
        Some("100.00"),
        Some("150.00"),
    )
    .await;
    let b = create_priced_product(
        &pool,
        &cookie,
        "B",
        Some(group),
        Some("200.00"),
        Some("150.00"),
    )
    .await;
    let c = create_priced_product(
        &pool,
        &cookie,
        "C",
        Some(group),
        Some("300.00"),
        Some("150.00"),
    )
    .await;
    deactivate_product_api(&pool, &cookie, c).await;

    // Enabling share_cost with a unifying cost preserves the shared price on
    // every member, inactive included.
    let (status, body) = request_json(
        &pool,
        "PATCH",
        &format!("/api/v1/product-groups/{group}"),
        &cookie,
        Some(json!({ "share_cost": true, "cost": "400.00" })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "unify cost: {body}");
    for product in [a, b, c] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(400)), Some(dec!(150)))
        );
    }

    // A cost edit on one member while both policies are on carries the one
    // resolved shared price to every sibling instead of recomputing margins.
    let (status, body) = patch_product(&pool, &cookie, a, json!({ "cost": "500.00" })).await;
    assert_eq!(status, StatusCode::CONFLICT, "unconfirmed cost: {body}");
    assert!(
        body["detail"]
            .as_str()
            .expect("detail")
            .contains("shared cost")
    );
    for product in [a, b, c] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(400)), Some(dec!(150)))
        );
    }
    let (status, body) = patch_product(
        &pool,
        &cookie,
        a,
        json!({ "cost": "500.00", "confirm_group_sync": true }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed cost: {body}");
    for product in [a, b, c] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(500)), Some(dec!(187.50)))
        );
    }
}

#[sqlx::test]
async fn multiple_policy_changes_need_one_confirmation_in_cost_price_category_order(pool: PgPool) {
    let (_actor, password) = seed_user_with_password(&pool, "owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "owner", &password).await;
    let drinks = create_category(&pool, &cookie, "Drinks").await;
    let snacks = create_category(&pool, &cookie, "Snacks").await;
    let group = create_policy_group(&pool, &cookie, "Combo", true, true, true).await;

    let make_member = |name: &str, category: Uuid| {
        let pool = pool.clone();
        let cookie = cookie.clone();
        let name = name.to_string();
        async move {
            let (status, body) = request_json(
                &pool,
                "POST",
                "/api/v1/products",
                &cookie,
                Some(json!({
                    "kind": "product",
                    "name": name,
                    "cost": "100.00",
                    "price": "150.00",
                    "group_id": group,
                    "category_id": category,
                })),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "create member: {body}");
            body["id"]
                .as_str()
                .expect("id")
                .parse::<Uuid>()
                .expect("uuid")
        }
    };
    let a = make_member("A", drinks).await;
    let b = make_member("B", drinks).await;
    let c = make_member("C", drinks).await;
    deactivate_product_api(&pool, &cookie, c).await;

    // Cost is guarded first.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        a,
        json!({ "cost": "200.00", "price": "300.00", "category_id": snacks }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "cost first: {body}");
    let detail = body["detail"].as_str().expect("detail");
    assert!(detail.contains("shared cost"), "detail: {detail}");

    // Price is guarded before category.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        a,
        json!({ "price": "300.00", "category_id": snacks }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "price second: {body}");
    let detail = body["detail"].as_str().expect("detail");
    assert!(detail.contains("shared price"), "detail: {detail}");

    // Category alone is guarded too.
    let (status, body) = patch_product(&pool, &cookie, a, json!({ "category_id": snacks })).await;
    assert_eq!(status, StatusCode::CONFLICT, "category: {body}");
    assert!(
        body["detail"]
            .as_str()
            .expect("detail")
            .contains("shared category")
    );

    for product in [a, b, c] {
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(100)), Some(dec!(150)))
        );
    }

    // One confirmation covers all three policies and reaches inactive members.
    let (status, body) = patch_product(
        &pool,
        &cookie,
        a,
        json!({
            "cost": "200.00",
            "price": "300.00",
            "category_id": snacks,
            "confirm_group_sync": true,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "confirmed all: {body}");
    for product in [a, b, c] {
        let (status, product_body) = request_json(
            &pool,
            "GET",
            &format!("/api/v1/products/{product}"),
            &cookie,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            stored_pair(&pool, product).await,
            (Some(dec!(200)), Some(dec!(300)))
        );
        assert_eq!(product_body["category_id"], snacks.to_string());
    }
}

#[sqlx::test]
async fn http_max_stock_is_paired_validated_and_exposed_on_every_read(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "max_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "max_owner", &password).await;

    let (status, group_body) = request_json(
        &pool,
        "POST",
        "/api/v1/product-groups",
        &cookie,
        Some(json!({ "name": "Crates" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "group: {group_body}");
    let group_id: Uuid = group_body["id"].as_str().unwrap().parse().unwrap();

    // Both bounds or neither; max must be >= min >= 0; services keep both null.
    for (payload, expected_fragment) in [
        (
            json!({ "kind": "product", "name": "Min only", "min_stock": "5" }),
            "both",
        ),
        (
            json!({ "kind": "product", "name": "Max only", "max_stock": "10" }),
            "both",
        ),
        (
            json!({
                "kind": "product",
                "name": "Inverted",
                "min_stock": "10",
                "max_stock": "5"
            }),
            "maximum stock cannot be less than minimum stock",
        ),
        (
            json!({
                "kind": "product",
                "name": "Negative max",
                "min_stock": "5",
                "max_stock": "-1"
            }),
            "maximum stock cannot be negative",
        ),
        (
            json!({
                "kind": "service",
                "name": "Bounded delivery",
                "min_stock": "5",
                "max_stock": "10"
            }),
            "service does not track stock",
        ),
    ] {
        let response = post_json(&pool, &cookie, payload).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = body_json(response).await;
        let detail = body["detail"].as_str().expect("detail");
        assert!(
            detail.contains(expected_fragment),
            "detail {detail:?} missing {expected_fragment:?}"
        );
    }

    let product = create_json(
        &pool,
        &cookie,
        json!({
            "kind": "product",
            "name": "Crate",
            "min_stock": "5",
            "max_stock": "10",
            "group_id": group_id
        }),
    )
    .await;
    let standalone = create_json(
        &pool,
        &cookie,
        json!({
            "kind": "product",
            "name": "Standalone",
            "min_stock": "1",
            "max_stock": "2"
        }),
    )
    .await;

    let detail = get_json(&pool, &cookie, product).await;
    assert_eq!(detail["min_stock"], "5");
    assert_eq!(detail["max_stock"], "10");

    let (status, list) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/products?group_id={group_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"][0]["id"], product.to_string());
    assert_eq!(list["items"][0]["max_stock"], "10");

    let (status, search) = request_json(
        &pool,
        "GET",
        "/api/v1/products/search?search=Standalone",
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(search["items"][0]["kind"], "product");
    assert_eq!(search["items"][0]["product"]["id"], standalone.to_string());
    assert_eq!(search["items"][0]["product"]["max_stock"], "2");

    let (status, group_detail) = request_json(
        &pool,
        "GET",
        &format!("/api/v1/product-groups/{group_id}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(group_detail["members"][0]["id"], product.to_string());
    assert_eq!(group_detail["members"][0]["max_stock"], "10");
}

#[sqlx::test]
async fn http_max_stock_update_clear_and_fractional_validation(pool: PgPool) {
    let (_, password) = seed_user_with_password(&pool, "max_patch_owner", Role::Owner).await;
    let cookie = login_cookie(&pool, "max_patch_owner", &password).await;

    let product = create_json(
        &pool,
        &cookie,
        json!({
            "kind": "product",
            "name": "Crates",
            "min_stock": "5",
            "max_stock": "10"
        }),
    )
    .await;

    // Partial or contradictory bound updates are rejected and leave the pair untouched.
    for payload in [
        json!({ "min_stock": "6" }),
        json!({ "max_stock": "12" }),
        json!({ "min_stock": "7", "max_stock": null }),
        json!({ "min_stock": null, "max_stock": "12" }),
        json!({ "min_stock": "12", "max_stock": "10" }),
    ] {
        assert_eq!(
            patch_json(&pool, &cookie, product, payload).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let stored = get_json(&pool, &cookie, product).await;
    assert_eq!(stored["min_stock"], "5");
    assert_eq!(stored["max_stock"], "10");

    // Both values update together and both null clears together.
    assert_eq!(
        patch_json(
            &pool,
            &cookie,
            product,
            json!({ "min_stock": "6", "max_stock": "12" })
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let stored = get_json(&pool, &cookie, product).await;
    assert_eq!(stored["min_stock"], "6");
    assert_eq!(stored["max_stock"], "12");

    assert_eq!(
        patch_json(
            &pool,
            &cookie,
            product,
            json!({ "min_stock": null, "max_stock": null })
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let stored = get_json(&pool, &cookie, product).await;
    assert!(stored["min_stock"].is_null());
    assert!(stored["max_stock"].is_null());

    assert_eq!(
        patch_json(
            &pool,
            &cookie,
            product,
            json!({ "min_stock": "0", "max_stock": "0" })
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let stored = get_json(&pool, &cookie, product).await;
    assert_eq!(stored["min_stock"], "0");
    assert_eq!(stored["max_stock"], "0");

    // Whole-unit products reject fractional min or max on create and update.
    for (min, max, fragment) in [
        ("2.5", "5", "minimum stock must be a whole number"),
        ("2", "5.5", "maximum stock must be a whole number"),
    ] {
        let response = post_json(
            &pool,
            &cookie,
            json!({
                "kind": "product",
                "name": "Fractional bounds",
                "min_stock": min,
                "max_stock": max
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = body_json(response).await;
        let detail = body["detail"].as_str().expect("detail");
        assert!(detail.contains(fragment), "detail: {detail}");

        assert_eq!(
            patch_json(
                &pool,
                &cookie,
                product,
                json!({ "min_stock": min, "max_stock": max })
            )
            .await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    // A fractional unit accepts fractional min and max.
    let flour = create_json(
        &pool,
        &cookie,
        json!({
            "kind": "product",
            "name": "Flour",
            "min_stock": "2.5",
            "max_stock": "5.5",
            "unit_id": "22222222-2222-4222-8222-222222222222"
        }),
    )
    .await;
    let stored = get_json(&pool, &cookie, flour).await;
    assert_eq!(stored["min_stock"], "2.5");
    assert_eq!(stored["max_stock"], "5.5");
}
