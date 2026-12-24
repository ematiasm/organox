//! Integration tests for purchase cost-change detection (S4) and bulk pricing updates (S5).

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, test_password};
use organox::auth::model::Role;
use organox::auth::repository::{self as auth_repo, NewUser};
use organox::auth::{password, validation};
use organox::catalog::model::ProductKind;
use organox::catalog::service::{
    self as catalog, CreateGroupInput, CreateProductInput, UpdateGroupInput, UpdateProductInput,
};
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use organox::purchases::service as purchases;
use organox::suppliers::service::{self as suppliers, CreateSupplierInput};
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
    serde_json::from_slice(&bytes).unwrap()
}

async fn seed_cash_method(pool: &PgPool) -> Uuid {
    let wallet_id = payments::create_wallet(
        pool,
        CreateWalletInput {
            name: "Main Cash".to_string(),
        },
    )
    .await
    .expect("wallet");
    payments::create_method(
        pool,
        CreateMethodInput {
            name: "Cash".to_string(),
            wallet_id,
        },
    )
    .await
    .expect("method")
}

async fn seed_product(
    pool: &PgPool,
    name: &str,
    cost: Option<Decimal>,
    price: Option<Decimal>,
) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            price,
            cost,
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("product")
}

async fn seed_supplier(pool: &PgPool, name: &str) -> Uuid {
    suppliers::create_supplier(
        pool,
        CreateSupplierInput {
            name: name.to_string(),
            tax_id: None,
            email: None,
            phone: None,
            credit_limit: None,
            payment_term_days: None,
        },
    )
    .await
    .expect("supplier")
}

#[sqlx::test]
async fn moving_into_a_group_sharing_cost_and_price_resolves_markup_from_inherited_cost(
    pool: PgPool,
) {
    let group = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Shared Both".to_string(),
            description: None,
            share_cost: false,
            share_price: false,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let a = seed_product(&pool, "A", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let b = seed_product(&pool, "B", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let blank_update = || UpdateProductInput {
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
    };
    for pid in [a, b] {
        catalog::update_product_with_group(&pool, pid, blank_update(), Some(Some(group)), false)
            .await
            .unwrap();
    }
    catalog::update_group(
        &pool,
        group,
        UpdateGroupInput {
            name: None,
            description: None,
            share_cost: Some(true),
            share_price: Some(true),
            share_category: None,
            is_active: None,
            cost: None,
            price: None,
            category_id: None,
        },
    )
    .await
    .unwrap();

    // Old cost 200 * 1.5 = 300; inherited cost 100 * 1.5 = shared 150.
    let c = seed_product(&pool, "C", Some(dec!(200.00)), Some(dec!(300.00))).await;
    let markup_move = UpdateProductInput {
        markup_percent: Some(dec!(50.00)),
        ..blank_update()
    };
    catalog::update_product_with_group(&pool, c, markup_move, Some(Some(group)), false)
        .await
        .unwrap();

    for pid in [a, b, c] {
        let p = catalog::get_product(&pool, pid).await.unwrap().product;
        assert_eq!(
            (p.cost, p.price),
            (Some(dec!(100.00)), Some(dec!(150.00))),
            "every member keeps the shared pair"
        );
    }
}

#[sqlx::test]
async fn complete_purchase_returns_cost_changes_for_increases_decreases_and_initial_only(
    pool: PgPool,
) {
    let (actor, password) = seed_user(&pool, "cc_owner", Role::Owner).await;
    let method_id = seed_cash_method(&pool).await;
    let supplier_id = seed_supplier(&pool, "Delta Foods").await;

    let p_inc = seed_product(&pool, "Inc Product", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let p_dec = seed_product(&pool, "Dec Product", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let p_init = seed_product(&pool, "Init Product", None, Some(dec!(250.00))).await;
    let p_same = seed_product(&pool, "Same Product", Some(dec!(50.00)), Some(dec!(75.00))).await;
    let p_zero = seed_product(&pool, "Zero Product", Some(dec!(50.00)), Some(dec!(75.00))).await;

    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, draft_id, Some(supplier_id))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, p_inc, dec!(1), dec!(120.00))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, p_dec, dec!(1), dec!(80.00))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, p_init, dec!(1), dec!(90.00))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, p_same, dec!(1), dec!(50.00))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, p_zero, dec!(1), dec!(0.00))
        .await
        .unwrap();

    let app = app(pool.clone());
    let cookie = login_cookie(&app, "cc_owner", &password).await;

    // Draft read exposes live catalog_cost per item for inline UI drift badges.
    let draft_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/purchases/{draft_id}"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(draft_res.status(), StatusCode::OK);
    let draft_json = json_body(draft_res).await;
    let inc_line = draft_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["product_id"] == p_inc.to_string())
        .unwrap();
    assert_eq!(inc_line["catalog_cost"], "100.00");
    let init_line = draft_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["product_id"] == p_init.to_string())
        .unwrap();
    assert!(init_line["catalog_cost"].is_null());

    // Complete purchase via HTTP and inspect cost_changes[].
    let complete_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "340.00" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(complete_res.status(), StatusCode::OK);
    let completed = json_body(complete_res).await;
    let changes = completed["cost_changes"]
        .as_array()
        .expect("cost_changes array");
    assert_eq!(
        changes.len(),
        3,
        "unchanged and $0 lines must be excluded from cost_changes"
    );

    let inc = changes
        .iter()
        .find(|c| c["product_id"] == p_inc.to_string())
        .expect("increase present");
    assert_eq!(inc["direction"], "increase");
    assert_eq!(inc["current_cost"], "100.00");
    assert_eq!(inc["new_cost"], "120.00");
    assert_eq!(inc["change_percent"], "20.00");
    assert_eq!(inc["current_price"], "150.00");
    assert_eq!(inc["suggested_price"], "180.00");
    assert!(inc["supplier_previous_cost"].is_null());
    assert!(inc["group_sync"].is_null());

    let dec_row = changes
        .iter()
        .find(|c| c["product_id"] == p_dec.to_string())
        .expect("decrease present");
    assert_eq!(dec_row["direction"], "decrease");
    assert_eq!(dec_row["current_cost"], "100.00");
    assert_eq!(dec_row["new_cost"], "80.00");
    assert_eq!(dec_row["change_percent"], "-20.00");
    assert_eq!(dec_row["suggested_price"], "120.00");

    let init_row = changes
        .iter()
        .find(|c| c["product_id"] == p_init.to_string())
        .expect("initial present");
    assert_eq!(init_row["direction"], "initial");
    assert!(init_row["current_cost"].is_null());
    assert_eq!(init_row["new_cost"], "90.00");
    assert!(init_row["change_percent"].is_null());
    assert_eq!(init_row["current_price"], "250.00");
    assert_eq!(init_row["suggested_price"], "250.00");

    // Second purchase from the same supplier at 140.00 reports supplier_previous_cost="120.00".
    let (draft2, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, draft2, Some(supplier_id))
        .await
        .unwrap();
    purchases::add_item(&pool, draft2, p_inc, dec!(1), dec!(140.00))
        .await
        .unwrap();
    let res2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft2}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "140.00" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res2.status(), StatusCode::OK);
    let completed2 = json_body(res2).await;
    let c2 = &completed2["cost_changes"][0];
    assert_eq!(c2["current_cost"], "100.00");
    assert_eq!(c2["new_cost"], "140.00");
    assert_eq!(c2["supplier_previous_cost"], "120.00");
    assert_eq!(c2["suggested_price"], "210.00");
}

#[sqlx::test]
async fn complete_purchase_reports_share_cost_group_sync_only_when_siblings_exist(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "grp_owner", Role::Owner).await;
    let method_id = seed_cash_method(&pool).await;
    let supplier_id = seed_supplier(&pool, "Group Supplier").await;

    let shared_group = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Gummies".to_string(),
            description: None,
            share_cost: true,
            share_price: false,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let solo_group = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Solo Shared".to_string(),
            description: None,
            share_cost: true,
            share_price: false,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;

    let p1 = seed_product(&pool, "Gummy Red", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let p2 = seed_product(&pool, "Gummy Blue", Some(dec!(100.00)), Some(dec!(160.00))).await;
    let p_solo = seed_product(&pool, "Solo Item", Some(dec!(100.00)), Some(dec!(150.00))).await;

    for (pid, gid) in [(p1, shared_group), (p2, shared_group), (p_solo, solo_group)] {
        catalog::update_product_with_group(
            &pool,
            pid,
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
            Some(Some(gid)),
            false,
        )
        .await
        .unwrap();
    }

    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, draft_id, Some(supplier_id))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, p1, dec!(1), dec!(125.00))
        .await
        .unwrap();
    purchases::add_item(&pool, draft_id, p_solo, dec!(1), dec!(125.00))
        .await
        .unwrap();

    let app = app(pool.clone());
    let cookie = login_cookie(&app, "grp_owner", &password).await;
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "250.00" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    let changes = body["cost_changes"].as_array().unwrap();
    let row_p1 = changes
        .iter()
        .find(|c| c["product_id"] == p1.to_string())
        .unwrap();
    assert_eq!(row_p1["group_sync"]["group_id"], shared_group.to_string());
    assert_eq!(row_p1["group_sync"]["group_name"], "Gummies");
    assert_eq!(row_p1["group_sync"]["sibling_count"], 1);
    assert_eq!(row_p1["group_sync"]["share_cost"], true);
    assert_eq!(row_p1["group_sync"]["share_price"], false);

    let row_solo = changes
        .iter()
        .find(|c| c["product_id"] == p_solo.to_string())
        .unwrap();
    assert!(row_solo["group_sync"].is_null());
}

#[sqlx::test]
async fn complete_purchase_reports_share_price_policy_booleans_in_group_sync(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "price_sync_owner", Role::Owner).await;
    let method_id = seed_cash_method(&pool).await;
    let supplier_id = seed_supplier(&pool, "Shared Price Supplier").await;

    let price_group = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Sodas".to_string(),
            description: None,
            share_cost: false,
            share_price: true,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let both_group = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Both".to_string(),
            description: None,
            share_cost: true,
            share_price: true,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let solo_price_group = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Solo Price".to_string(),
            description: None,
            share_cost: false,
            share_price: true,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;

    let price_a = seed_product(&pool, "Cola", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let price_b = seed_product(&pool, "Fanta", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let both_a = seed_product(&pool, "A", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let both_b = seed_product(&pool, "B", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let solo = seed_product(&pool, "Solo", Some(dec!(100.00)), Some(dec!(150.00))).await;

    for (pid, gid) in [
        (price_a, price_group),
        (price_b, price_group),
        (both_a, both_group),
        (both_b, both_group),
        (solo, solo_price_group),
    ] {
        catalog::update_product_with_group(
            &pool,
            pid,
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
            Some(Some(gid)),
            false,
        )
        .await
        .unwrap();
    }

    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, draft_id, Some(supplier_id))
        .await
        .unwrap();
    for (pid, cost) in [
        (price_a, dec!(125.00)),
        (both_a, dec!(130.00)),
        (solo, dec!(125.00)),
    ] {
        purchases::add_item(&pool, draft_id, pid, dec!(1), cost)
            .await
            .unwrap();
    }

    let app = app(pool.clone());
    let cookie = login_cookie(&app, "price_sync_owner", &password).await;
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "payments": [{ "payment_method_id": method_id, "amount": "380.00" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    let changes = body["cost_changes"].as_array().unwrap();

    let price_row = changes
        .iter()
        .find(|c| c["product_id"] == price_a.to_string())
        .expect("price-group cost change");
    assert_eq!(price_row["group_sync"]["group_id"], price_group.to_string());
    assert_eq!(price_row["group_sync"]["group_name"], "Sodas");
    assert_eq!(price_row["group_sync"]["sibling_count"], 1);
    assert_eq!(price_row["group_sync"]["share_cost"], false);
    assert_eq!(price_row["group_sync"]["share_price"], true);

    let both_row = changes
        .iter()
        .find(|c| c["product_id"] == both_a.to_string())
        .expect("both-policy cost change");
    assert_eq!(both_row["group_sync"]["group_id"], both_group.to_string());
    assert_eq!(both_row["group_sync"]["share_cost"], true);
    assert_eq!(both_row["group_sync"]["share_price"], true);

    let solo_row = changes
        .iter()
        .find(|c| c["product_id"] == solo.to_string())
        .expect("solo cost change");
    assert!(solo_row["group_sync"].is_null());
}

#[sqlx::test]
async fn bulk_pricing_share_price_group_propagates_price_and_requires_confirmation(pool: PgPool) {
    let (_actor, password) = seed_user(&pool, "shared_price_bulk", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "shared_price_bulk", &password).await;

    let group = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Sodas".to_string(),
            description: None,
            share_cost: false,
            share_price: true,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let a = seed_product(&pool, "Cola", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let b = seed_product(&pool, "Fanta", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let inactive = seed_product(&pool, "Sprite", Some(dec!(100.00)), Some(dec!(150.00))).await;
    for pid in [a, b, inactive] {
        catalog::update_product_with_group(
            &pool,
            pid,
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
            Some(Some(group)),
            false,
        )
        .await
        .unwrap();
    }
    catalog::deactivate_product(&pool, inactive).await.unwrap();

    // Explicit price change with an unchanged cost still rewrites siblings:
    // without confirmation it is 409 naming the two siblings and writes nothing.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": a, "cost": "100.00", "price": "180.00" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let body = json_body(res).await;
    let detail = body["detail"].as_str().expect("detail");
    assert!(
        detail.contains('2') && detail.contains("price"),
        "the detail must name the sibling count and price policy: {detail}"
    );
    for pid in [a, b, inactive] {
        let product = catalog::get_product(&pool, pid).await.unwrap().product;
        assert_eq!(
            (product.cost, product.price),
            (Some(dec!(100.00)), Some(dec!(150.00)))
        );
    }

    // Confirmed: every member, inactive included, receives the named price.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": a, "cost": "100.00", "price": "180.00", "confirm_group_sync": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["updated_count"], 1);
    assert_eq!(body["synced_sibling_count"], 2);
    for pid in [a, b, inactive] {
        let product = catalog::get_product(&pool, pid).await.unwrap().product;
        assert_eq!(
            (product.cost, product.price),
            (Some(dec!(100.00)), Some(dec!(180.00)))
        );
    }

    // Repeating the current shared price is not a change: no confirmation needed.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": a, "cost": "100.00", "price": "180.00" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["synced_sibling_count"], 0);

    // Two requested items in the same group: the one naming the price sets it
    // for the other one too, and the inactive sibling follows.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": a, "cost": "100.00", "price": "210.00", "confirm_group_sync": true },
                            { "product_id": b, "cost": "100.00", "confirm_group_sync": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["updated_count"], 2);
    assert_eq!(body["synced_sibling_count"], 1);
    for pid in [a, b, inactive] {
        let product = catalog::get_product(&pool, pid).await.unwrap().product;
        assert_eq!(
            (product.cost, product.price),
            (Some(dec!(100.00)), Some(dec!(210.00)))
        );
    }
}

#[sqlx::test]
async fn bulk_pricing_share_price_group_rejects_conflicting_prices_and_preserves_shared_price(
    pool: PgPool,
) {
    let (_actor, password) = seed_user(&pool, "shared_price_conflict", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "shared_price_conflict", &password).await;

    let group = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Juices".to_string(),
            description: None,
            share_cost: false,
            share_price: true,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let a = seed_product(&pool, "Apple", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let b = seed_product(&pool, "Orange", Some(dec!(100.00)), Some(dec!(150.00))).await;
    for pid in [a, b] {
        catalog::update_product_with_group(
            &pool,
            pid,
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
            Some(Some(group)),
            false,
        )
        .await
        .unwrap();
    }

    // Two requested items naming different sale prices in one share_price group -> 422.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": a, "cost": "100.00", "price": "180.00", "confirm_group_sync": true },
                            { "product_id": b, "cost": "100.00", "price": "190.00", "confirm_group_sync": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = json_body(res).await;
    assert!(
        body["detail"].as_str().expect("detail").contains("Juices"),
        "the detail must name the group: {body}"
    );
    for pid in [a, b] {
        let product = catalog::get_product(&pool, pid).await.unwrap().product;
        assert_eq!(
            (product.cost, product.price),
            (Some(dec!(100.00)), Some(dec!(150.00)))
        );
    }

    // A cost-only edit with no named price preserves the shared sale price
    // instead of recomputing the requested item's margin ratio.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": a, "cost": "120.00" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["updated_count"], 1);
    assert_eq!(body["synced_sibling_count"], 0);
    let pa = catalog::get_product(&pool, a).await.unwrap().product;
    let pb = catalog::get_product(&pool, b).await.unwrap().product;
    assert_eq!(
        (pa.cost, pa.price),
        (Some(dec!(120.00)), Some(dec!(150.00)))
    );
    assert_eq!(
        (pb.cost, pb.price),
        (Some(dec!(100.00)), Some(dec!(150.00)))
    );
}

#[sqlx::test]
async fn bulk_pricing_share_cost_and_share_price_groups_carry_the_shared_price(pool: PgPool) {
    let (_actor, password) = seed_user(&pool, "both_bulk_owner", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "both_bulk_owner", &password).await;

    let group = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Combo".to_string(),
            description: None,
            share_cost: true,
            share_price: true,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let a = seed_product(&pool, "Combo A", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let b = seed_product(&pool, "Combo B", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let inactive = seed_product(&pool, "Combo C", Some(dec!(100.00)), Some(dec!(150.00))).await;
    for pid in [a, b, inactive] {
        catalog::update_product_with_group(
            &pool,
            pid,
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
            Some(Some(group)),
            false,
        )
        .await
        .unwrap();
    }
    catalog::deactivate_product(&pool, inactive).await.unwrap();

    // Cost and price change together: one confirmation covers both, and the
    // shared price reaches every member instead of ratio-derived sibling prices.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": a, "cost": "200.00", "price": "180.00", "confirm_group_sync": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["updated_count"], 1);
    assert_eq!(body["synced_sibling_count"], 2);
    for pid in [a, b, inactive] {
        let product = catalog::get_product(&pool, pid).await.unwrap().product;
        assert_eq!(
            (product.cost, product.price),
            (Some(dec!(200.00)), Some(dec!(180.00)))
        );
    }

    // A later cost-only propagation carries the shared sale price instead of
    // recomputing each sibling's old margin ratio.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": a, "cost": "250.00", "confirm_group_sync": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["synced_sibling_count"], 2);
    for pid in [a, b, inactive] {
        let product = catalog::get_product(&pool, pid).await.unwrap().product;
        assert_eq!(
            (product.cost, product.price),
            (Some(dec!(250.00)), Some(dec!(180.00)))
        );
    }
}

#[sqlx::test]
async fn bulk_pricing_updates_products_atomically_and_handles_share_cost_groups(pool: PgPool) {
    let (_actor, password) = seed_user(&pool, "bulk_owner", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "bulk_owner", &password).await;

    let p_ratio = seed_product(&pool, "Ratio Prod", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let p_custom = seed_product(&pool, "Custom Prod", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let p_init = seed_product(&pool, "Init Prod", None, Some(dec!(250.00))).await;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": p_ratio, "cost": "120.00" },
                            { "product_id": p_custom, "cost": "120.00", "price": "200.00" },
                            { "product_id": p_init, "cost": "90.00" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["updated_count"], 3);
    assert_eq!(body["synced_sibling_count"], 0);

    let r1 = catalog::get_product(&pool, p_ratio).await.unwrap();
    assert_eq!(r1.product.cost, Some(dec!(120.00)));
    assert_eq!(r1.product.price, Some(dec!(180.00)));

    let r2 = catalog::get_product(&pool, p_custom).await.unwrap();
    assert_eq!(r2.product.cost, Some(dec!(120.00)));
    assert_eq!(r2.product.price, Some(dec!(200.00)));

    let r3 = catalog::get_product(&pool, p_init).await.unwrap();
    assert_eq!(r3.product.cost, Some(dec!(90.00)));
    assert_eq!(r3.product.price, Some(dec!(250.00)));

    // Share-cost group with 3 members: A, B, C.
    let grp = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Filters".to_string(),
            description: None,
            share_cost: true,
            share_price: false,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let ga = seed_product(&pool, "Filter A", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let gb = seed_product(&pool, "Filter B", Some(dec!(100.00)), Some(dec!(200.00))).await;
    let gc = seed_product(&pool, "Filter C", Some(dec!(100.00)), Some(dec!(300.00))).await;
    for pid in [ga, gb, gc] {
        catalog::update_product_with_group(
            &pool,
            pid,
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
            Some(Some(grp)),
            false,
        )
        .await
        .unwrap();
    }

    // Without confirm_group_sync -> 409, atomic rollback (p_ratio stays 120.00).
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": p_ratio, "cost": "130.00" },
                            { "product_id": ga, "cost": "120.00", "price": "180.00" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(
        catalog::get_product(&pool, p_ratio)
            .await
            .unwrap()
            .product
            .cost,
        Some(dec!(120.00))
    );
    for (pid, expected) in [
        (ga, (Some(dec!(100.00)), Some(dec!(150.00)))),
        (gb, (Some(dec!(100.00)), Some(dec!(200.00)))),
    ] {
        let p = catalog::get_product(&pool, pid).await.unwrap().product;
        assert_eq!(
            (p.cost, p.price),
            expected,
            "a rejected 409 must not rewrite {pid}"
        );
    }

    // Two items in the same share_cost group with conflicting costs -> 422.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": ga, "cost": "120.00", "confirm_group_sync": true },
                            { "product_id": gb, "cost": "130.00", "confirm_group_sync": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Two items in the same share_cost group with matching cost + custom prices + confirm -> updates both and syncs C!
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": ga, "cost": "120.00", "price": "190.00", "confirm_group_sync": true },
                            { "product_id": gb, "cost": "120.00", "price": "250.00", "confirm_group_sync": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["updated_count"], 2);
    assert_eq!(body["synced_sibling_count"], 1);

    let ra = catalog::get_product(&pool, ga).await.unwrap().product;
    let rb = catalog::get_product(&pool, gb).await.unwrap().product;
    let rc = catalog::get_product(&pool, gc).await.unwrap().product;
    assert_eq!(
        (ra.cost, ra.price),
        (Some(dec!(120.00)), Some(dec!(190.00)))
    );
    assert_eq!(
        (rb.cost, rb.price),
        (Some(dec!(120.00)), Some(dec!(250.00)))
    );
    assert_eq!(
        (rc.cost, rc.price),
        (Some(dec!(120.00)), Some(dec!(360.00)))
    );

    // A named price on an unchanged cost is local: no confirmation, no sibling rewrite.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": ga, "cost": "120.00", "price": "205.00" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["synced_sibling_count"], 0);
    let ra = catalog::get_product(&pool, ga).await.unwrap().product;
    let rc = catalog::get_product(&pool, gc).await.unwrap().product;
    assert_eq!(
        (ra.cost, ra.price),
        (Some(dec!(120.00)), Some(dec!(205.00)))
    );
    assert_eq!(
        (rc.cost, rc.price),
        (Some(dec!(120.00)), Some(dec!(360.00)))
    );
}

#[sqlx::test]
async fn bulk_pricing_propagates_the_chosen_sale_price_to_share_cost_siblings(pool: PgPool) {
    let (_actor, password) = seed_user(&pool, "bulk_price_owner", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "bulk_price_owner", &password).await;

    // Shared-cost group with two active variants and one inactive variant.
    // Every variant starts with the shared cost but its own sale price.
    let grp = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Mogul".to_string(),
            description: None,
            share_cost: true,
            share_price: false,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let oso = seed_product(
        &pool,
        "Mogul Oso 30g",
        Some(dec!(100.00)),
        Some(dec!(150.00)),
    )
    .await;
    let extreme = seed_product(
        &pool,
        "Mogul Oso Extreme 30g",
        Some(dec!(100.00)),
        Some(dec!(200.00)),
    )
    .await;
    let inactive = seed_product(
        &pool,
        "Mogul Oso Discontinued",
        Some(dec!(100.00)),
        Some(dec!(300.00)),
    )
    .await;
    for pid in [oso, extreme, inactive] {
        catalog::update_product_with_group(
            &pool,
            pid,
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
            Some(Some(grp)),
            false,
        )
        .await
        .unwrap();
    }
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/products/{inactive}/deactivate"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    // Updating one member with a chosen sale price (as the purchase cost-review
    // drawer does after rounding) updates that price on every group member,
    // inactive ones included.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": oso, "cost": "120.00", "price": "190.00", "confirm_group_sync": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["updated_count"], 1);
    assert_eq!(body["synced_sibling_count"], 2);

    for pid in [oso, extreme, inactive] {
        let product = catalog::get_product(&pool, pid).await.unwrap().product;
        assert_eq!(
            (product.cost, product.price),
            (Some(dec!(120.00)), Some(dec!(190.00))),
            "sibling {pid} must share the chosen price"
        );
    }
}

#[sqlx::test]
async fn bulk_pricing_rejects_empty_duplicates_missing_and_unauthenticated(pool: PgPool) {
    let (_actor, password) = seed_user(&pool, "val_owner", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "val_owner", &password).await;
    let p1 = seed_product(&pool, "Valid Prod", Some(dec!(100.00)), Some(dec!(150.00))).await;

    // Unauthenticated -> 401
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "items": [] }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Empty -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(json!({ "items": [] }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Duplicate product_id -> 422
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": p1, "cost": "110.00" },
                            { "product_id": p1, "cost": "120.00" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Missing product -> 404, atomic rollback leaves p1 untouched.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": p1, "cost": "150.00" },
                            { "product_id": Uuid::now_v7(), "cost": "150.00" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        catalog::get_product(&pool, p1).await.unwrap().product.cost,
        Some(dec!(100.00))
    );
}

#[sqlx::test]
async fn bulk_pricing_rejects_more_than_500_and_applies_exactly_500(pool: PgPool) {
    let (_actor, password) = seed_user(&pool, "bulk_cap_owner", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "bulk_cap_owner", &password).await;

    let items_501: Vec<Value> = (0..501)
        .map(|i| json!({ "product_id": Uuid::now_v7(), "cost": format!("12.{:02}", i % 100) }))
        .collect();
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(json!({ "items": items_501 }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let mut ids = Vec::with_capacity(500);
    for i in 0..500 {
        ids.push(
            seed_product(
                &pool,
                &format!("Cap Item {i:03}"),
                Some(dec!(10.00)),
                Some(dec!(15.00)),
            )
            .await,
        );
    }
    let items_500: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "product_id": id, "cost": "12.00" }))
        .collect();
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(json!({ "items": items_500 }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["updated_count"], 500);
    assert_eq!(body["synced_sibling_count"], 0);
    let p = catalog::get_product(&pool, ids[0]).await.unwrap().product;
    assert_eq!((p.cost, p.price), (Some(dec!(12.00)), Some(dec!(18.00))));
}

#[sqlx::test]
async fn bulk_pricing_single_item_share_cost_propagates_to_all_siblings(pool: PgPool) {
    let (_actor, password) = seed_user(&pool, "single_sync_owner", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "single_sync_owner", &password).await;

    let grp = catalog::create_group(
        &pool,
        CreateGroupInput {
            name: "Single Sync Group".to_string(),
            description: None,
            share_cost: true,
            share_price: false,
            share_category: false,
        },
    )
    .await
    .unwrap()
    .group
    .id;
    let ga = seed_product(&pool, "Sync A", Some(dec!(100.00)), Some(dec!(150.00))).await;
    let gb = seed_product(&pool, "Sync B", Some(dec!(100.00)), Some(dec!(200.00))).await;
    let gc = seed_product(&pool, "Sync C", Some(dec!(100.00)), Some(dec!(300.00))).await;
    for pid in [ga, gb, gc] {
        catalog::update_product_with_group(
            &pool,
            pid,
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
            Some(Some(grp)),
            false,
        )
        .await
        .unwrap();
    }

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/products/bulk-pricing")
                .header("cookie", &cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "items": [
                            { "product_id": ga, "cost": "120.00", "confirm_group_sync": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["updated_count"], 1);
    assert_eq!(body["synced_sibling_count"], 2);

    let ra = catalog::get_product(&pool, ga).await.unwrap().product;
    let rb = catalog::get_product(&pool, gb).await.unwrap().product;
    let rc = catalog::get_product(&pool, gc).await.unwrap().product;
    assert_eq!(
        (ra.cost, ra.price),
        (Some(dec!(120.00)), Some(dec!(180.00)))
    );
    assert_eq!(
        (rb.cost, rb.price),
        (Some(dec!(120.00)), Some(dec!(240.00)))
    );
    assert_eq!(
        (rc.cost, rc.price),
        (Some(dec!(120.00)), Some(dec!(360.00)))
    );
}

#[sqlx::test]
async fn complete_purchase_supplier_previous_cost_tracks_repeat_then_shift(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "sup_prev_owner", Role::Owner).await;
    let method_id = seed_cash_method(&pool).await;
    let supplier_id = seed_supplier(&pool, "Repeat Shift Supplier").await;
    // Catalog cost is 120, sale price is 180 (1.5x margin ratio).
    let product_id = seed_product(
        &pool,
        "Repeat Shift Product",
        Some(dec!(120.00)),
        Some(dec!(180.00)),
    )
    .await;

    let app = app(pool.clone());
    let cookie = login_cookie(&app, "sup_prev_owner", &password).await;

    // Helper to open, populate, and complete a single-line purchase via HTTP.
    let complete_at = |unit_cost: Decimal| {
        let pool = pool.clone();
        let app = app.clone();
        let cookie = cookie.clone();
        async move {
            let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
            purchases::set_supplier(&pool, draft_id, Some(supplier_id))
                .await
                .unwrap();
            purchases::add_item(&pool, draft_id, product_id, dec!(1), unit_cost)
                .await
                .unwrap();
            let res = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/purchases/{draft_id}/complete"))
                        .header("cookie", &cookie)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "payments": [{ "payment_method_id": method_id, "amount": unit_cost.to_string() }]
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            json_body(res).await
        }
    };

    // 1st purchase at 100: new supplier record -> supplier_previous_cost is null.
    let b1 = complete_at(dec!(100.00)).await;
    assert_eq!(b1["cost_changes"].as_array().unwrap().len(), 1);
    assert!(b1["cost_changes"][0]["supplier_previous_cost"].is_null());
    assert_eq!(b1["cost_changes"][0]["suggested_price"], "150.00");

    // 2nd purchase at 100 (repeat cost): supplier_previous_cost remains null.
    let b2 = complete_at(dec!(100.00)).await;
    assert_eq!(b2["cost_changes"].as_array().unwrap().len(), 1);
    assert!(b2["cost_changes"][0]["supplier_previous_cost"].is_null());
    assert_eq!(b2["cost_changes"][0]["suggested_price"], "150.00");

    // 3rd purchase at 90 (cost shifts): supplier_previous_cost becomes 100.00, suggested_price 135.00.
    let b3 = complete_at(dec!(90.00)).await;
    assert_eq!(b3["cost_changes"].as_array().unwrap().len(), 1);
    assert_eq!(b3["cost_changes"][0]["supplier_previous_cost"], "100.00");
    assert_eq!(b3["cost_changes"][0]["suggested_price"], "135.00");
}
