//! Integration tests for per-supplier product cost history (S1, S2, S3).

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, test_password};
use organox::auth::model::Role;
use organox::auth::repository::{self as auth_repo, NewUser};
use organox::auth::{password, validation};
use organox::catalog::model::ProductKind;
use organox::catalog::service::{self as catalog, CreateProductInput};
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use organox::purchases::model::PurchasePaymentInput;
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

async fn seed_product(pool: &PgPool, name: &str, cost: Option<Decimal>) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            price: Some(dec!(200.00)),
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

async fn complete_single_line_purchase(
    pool: &PgPool,
    actor: Uuid,
    supplier_id: Uuid,
    product_id: Uuid,
    unit_cost: Decimal,
    method_id: Uuid,
) -> Uuid {
    let (draft_id, _) = purchases::open_draft(pool, actor).await.expect("draft");
    purchases::set_supplier(pool, draft_id, Some(supplier_id))
        .await
        .expect("set supplier");
    purchases::add_item(pool, draft_id, product_id, dec!(1), unit_cost)
        .await
        .expect("add item");
    let payments_in = if unit_cost > Decimal::ZERO {
        vec![PurchasePaymentInput {
            payment_method_id: method_id,
            amount: unit_cost,
            reference_number: None,
            note: None,
        }]
    } else {
        vec![]
    };
    let completed = purchases::complete(pool, draft_id, actor, &payments_in, Decimal::ZERO, None)
        .await
        .expect("complete purchase");
    completed.purchase_id
}

#[sqlx::test]
async fn supplier_cost_tracks_previous_and_current_and_preserves_previous_on_repeats(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "cost_owner", Role::Owner).await;
    let method_id = seed_cash_method(&pool).await;
    let product_id = seed_product(&pool, "Olive Oil 1L", Some(dec!(100.00))).await;
    let supplier_id = seed_supplier(&pool, "Andes Wholesale").await;

    let app = app(pool.clone());
    let cookie = login_cookie(&app, "cost_owner", &password).await;

    // Purchase 1 at 100.00 -> current=100.00, previous=null.
    let p1 = complete_single_line_purchase(
        &pool,
        actor,
        supplier_id,
        product_id,
        dec!(100.00),
        method_id,
    )
    .await;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{product_id}/supplier-costs"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let rows = json_body(res).await;
    let items = rows.as_array().expect("array");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["supplier_id"], supplier_id.to_string());
    assert_eq!(items[0]["supplier_name"], "Andes Wholesale");
    assert_eq!(items[0]["current_cost"], "100.00");
    assert!(items[0]["previous_cost"].is_null());
    assert!(items[0]["change_percent"].is_null());
    assert_eq!(items[0]["last_purchase_id"], p1.to_string());
    let t1 = items[0]["current_cost_updated_at"]
        .as_str()
        .unwrap()
        .to_string();

    // Purchase 2 at 100.00 (same price) -> previous stays null, timestamp stays t1, last_purchase_id=p2.
    let p2 = complete_single_line_purchase(
        &pool,
        actor,
        supplier_id,
        product_id,
        dec!(100.00),
        method_id,
    )
    .await;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{product_id}/supplier-costs"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let items = json_body(res).await;
    assert_eq!(items[0]["current_cost"], "100.00");
    assert!(items[0]["previous_cost"].is_null());
    assert_eq!(items[0]["current_cost_updated_at"], t1);
    assert_eq!(items[0]["last_purchase_id"], p2.to_string());

    // Purchase 3 at 120.00 -> current=120.00, previous=100.00, change_percent="20.00".
    let p3 = complete_single_line_purchase(
        &pool,
        actor,
        supplier_id,
        product_id,
        dec!(120.00),
        method_id,
    )
    .await;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{product_id}/supplier-costs"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let items = json_body(res).await;
    assert_eq!(items[0]["current_cost"], "120.00");
    assert_eq!(items[0]["previous_cost"], "100.00");
    assert_eq!(items[0]["change_percent"], "20.00");
    assert_eq!(items[0]["last_purchase_id"], p3.to_string());
    let t3 = items[0]["current_cost_updated_at"]
        .as_str()
        .unwrap()
        .to_string();

    // Purchase 4 at 120.00 (repeat) -> previous stays 100.00 (never overwritten with 120.00), timestamp stays t3.
    let p4 = complete_single_line_purchase(
        &pool,
        actor,
        supplier_id,
        product_id,
        dec!(120.00),
        method_id,
    )
    .await;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/suppliers/{supplier_id}/product-costs"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let supplier_items = json_body(res).await;
    assert_eq!(supplier_items.as_array().unwrap().len(), 1);
    assert_eq!(supplier_items[0]["product_id"], product_id.to_string());
    assert_eq!(supplier_items[0]["product_name"], "Olive Oil 1L");
    assert_eq!(supplier_items[0]["current_cost"], "120.00");
    assert_eq!(supplier_items[0]["previous_cost"], "100.00");
    assert_eq!(supplier_items[0]["change_percent"], "20.00");
    assert_eq!(supplier_items[0]["current_cost_updated_at"], t3);
    assert_eq!(supplier_items[0]["last_purchase_id"], p4.to_string());

    // Purchase 5 at 90.00 (decrease) -> current=90.00, previous=120.00, change_percent="-25.00".
    let p5 = complete_single_line_purchase(
        &pool,
        actor,
        supplier_id,
        product_id,
        dec!(90.00),
        method_id,
    )
    .await;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{product_id}/supplier-costs"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let items = json_body(res).await;
    assert_eq!(items[0]["current_cost"], "90.00");
    assert_eq!(items[0]["previous_cost"], "120.00");
    assert_eq!(items[0]["change_percent"], "-25.00");
    assert_eq!(items[0]["last_purchase_id"], p5.to_string());
}

#[sqlx::test]
async fn multiple_suppliers_are_independent_and_zero_or_uncompleted_purchases_are_ignored(
    pool: PgPool,
) {
    let (actor, password) = seed_user(&pool, "multi_owner", Role::Owner).await;
    let method_id = seed_cash_method(&pool).await;
    let product_id = seed_product(&pool, "Coffee Beans", Some(dec!(50.00))).await;
    let sup_a = seed_supplier(&pool, "Supplier A").await;
    let sup_b = seed_supplier(&pool, "Supplier B").await;
    let sup_zero = seed_supplier(&pool, "Free Sample Co").await;

    let p_a =
        complete_single_line_purchase(&pool, actor, sup_a, product_id, dec!(50.00), method_id)
            .await;
    let _p_b =
        complete_single_line_purchase(&pool, actor, sup_b, product_id, dec!(65.00), method_id)
            .await;

    // Zero-cost purchase from Supplier A must NOT overwrite Supplier A's cost or last_purchase_id.
    let _p_a_zero =
        complete_single_line_purchase(&pool, actor, sup_a, product_id, dec!(0.00), method_id).await;
    // Zero-cost purchase from a brand new supplier creates no row at all.
    let _p_zero =
        complete_single_line_purchase(&pool, actor, sup_zero, product_id, dec!(0.00), method_id)
            .await;

    // Draft and discarded purchases must never touch product_supplier_costs.
    let (draft_id, _) = purchases::open_draft(&pool, actor).await.expect("draft");
    purchases::set_supplier(&pool, draft_id, Some(sup_a))
        .await
        .expect("set supplier");
    purchases::add_item(&pool, draft_id, product_id, dec!(2), dec!(999.00))
        .await
        .expect("add item");
    purchases::cancel(&pool, draft_id).await.expect("cancel");

    let app = app(pool.clone());
    let cookie = login_cookie(&app, "multi_owner", &password).await;

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{product_id}/supplier-costs"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let items = json_body(res).await;
    let arr = items.as_array().expect("array");
    assert_eq!(
        arr.len(),
        2,
        "only suppliers with positive unit_cost appear"
    );

    let row_a = arr
        .iter()
        .find(|r| r["supplier_id"] == sup_a.to_string())
        .expect("supplier A present");
    assert_eq!(row_a["current_cost"], "50.00");
    assert!(row_a["previous_cost"].is_null());
    assert_eq!(row_a["last_purchase_id"], p_a.to_string());

    let row_b = arr
        .iter()
        .find(|r| r["supplier_id"] == sup_b.to_string())
        .expect("supplier B present");
    assert_eq!(row_b["current_cost"], "65.00");
    assert!(row_b["previous_cost"].is_null());

    // Supplier with only zero-cost purchase returns empty list.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/suppliers/{sup_zero}/product-costs"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await, json!([]));
}

#[sqlx::test]
async fn supplier_cost_endpoints_require_auth_and_return_404_when_missing(pool: PgPool) {
    let (_actor, password) = seed_user(&pool, "auth_owner", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "auth_owner", &password).await;
    let missing = Uuid::now_v7();

    // Unauthenticated -> 401
    for path in [
        format!("/api/v1/products/{missing}/supplier-costs"),
        format!("/api/v1/suppliers/{missing}/product-costs"),
    ] {
        let res = app
            .clone()
            .oneshot(Request::builder().uri(&path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&path)
                    .header("cookie", &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}

#[sqlx::test]
async fn preferred_supplier_is_exclusive_and_persists_in_both_cost_lists(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "preferred_owner", Role::Owner).await;
    let method_id = seed_cash_method(&pool).await;
    let product_id = seed_product(&pool, "Preferred Product", Some(dec!(100.00))).await;
    let sup_a = seed_supplier(&pool, "Supplier A").await;
    let sup_b = seed_supplier(&pool, "Supplier B").await;

    complete_single_line_purchase(&pool, actor, sup_a, product_id, dec!(10.00), method_id).await;
    complete_single_line_purchase(&pool, actor, sup_b, product_id, dec!(20.00), method_id).await;

    let app = app(pool.clone());
    let cookie = login_cookie(&app, "preferred_owner", &password).await;

    let get_product_costs = || {
        app.clone().oneshot(
            Request::builder()
                .uri(format!("/api/v1/products/{product_id}/supplier-costs"))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let patch_preferred = |supplier_id: Uuid, body: Value| {
        let cookie = cookie.clone();
        let app = app.clone();
        async move {
            app.oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!(
                        "/api/v1/products/{product_id}/supplier-costs/{supplier_id}"
                    ))
                    .header("cookie", &cookie)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };

    // Both rows start non-preferred in both list endpoints.
    let res = get_product_costs().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let items = json_body(res).await;
    assert_eq!(items.as_array().unwrap().len(), 2);
    for row in items.as_array().unwrap() {
        assert_eq!(row["is_preferred"], false);
    }
    for supplier in [sup_a, sup_b] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/suppliers/{supplier}/product-costs"))
                    .header("cookie", &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let items = json_body(res).await;
        assert_eq!(items[0]["is_preferred"], false);
    }

    // Setting A preferred returns the updated row.
    let res = patch_preferred(sup_a, json!({ "is_preferred": true })).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["supplier_id"], sup_a.to_string());
    assert_eq!(body["is_preferred"], true);
    assert_eq!(body["current_cost"], "10.00");

    let preferred_row = |items: &Value, supplier: Uuid| {
        items
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["supplier_id"] == supplier.to_string())
            .unwrap()
            .clone()
    };
    let res = get_product_costs().await.unwrap();
    let items = json_body(res).await;
    assert_eq!(preferred_row(&items, sup_a)["is_preferred"], true);
    assert_eq!(preferred_row(&items, sup_b)["is_preferred"], false);

    for (supplier, expected) in [(sup_a, true), (sup_b, false)] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/suppliers/{supplier}/product-costs"))
                    .header("cookie", &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let items = json_body(res).await;
        assert_eq!(items[0]["product_id"], product_id.to_string());
        assert_eq!(items[0]["is_preferred"], expected);
    }

    // Setting B preferred atomically clears A.
    let res = patch_preferred(sup_b, json!({ "is_preferred": true })).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await["is_preferred"], true);
    let res = get_product_costs().await.unwrap();
    let items = json_body(res).await;
    assert_eq!(preferred_row(&items, sup_a)["is_preferred"], false);
    assert_eq!(preferred_row(&items, sup_b)["is_preferred"], true);

    // Setting B false leaves no preferred supplier.
    let res = patch_preferred(sup_b, json!({ "is_preferred": false })).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res).await["is_preferred"], false);
    let res = get_product_costs().await.unwrap();
    let items = json_body(res).await;
    assert_eq!(preferred_row(&items, sup_a)["is_preferred"], false);
    assert_eq!(preferred_row(&items, sup_b)["is_preferred"], false);
}

#[sqlx::test]
async fn preferred_supplier_endpoint_returns_404_and_validates_body(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "preferred_err_owner", Role::Owner).await;
    let method_id = seed_cash_method(&pool).await;
    let product_with_cost = seed_product(&pool, "Has Cost", Some(dec!(100.00))).await;
    let product_without_cost = seed_product(&pool, "No Cost", Some(dec!(100.00))).await;
    let supplier = seed_supplier(&pool, "Supplier Present").await;
    let missing_supplier = Uuid::now_v7();
    let missing_product = Uuid::now_v7();

    complete_single_line_purchase(
        &pool,
        actor,
        supplier,
        product_with_cost,
        dec!(10.00),
        method_id,
    )
    .await;

    let app = app(pool.clone());
    let cookie = login_cookie(&app, "preferred_err_owner", &password).await;
    let patch = |product_id: Uuid, supplier_id: Uuid, body: Option<Value>| {
        let cookie = cookie.clone();
        let app = app.clone();
        async move {
            let mut builder = Request::builder()
                .method("PATCH")
                .uri(format!(
                    "/api/v1/products/{product_id}/supplier-costs/{supplier_id}"
                ))
                .header("cookie", &cookie);
            let body = match body {
                Some(value) => {
                    builder = builder.header("content-type", "application/json");
                    Body::from(value.to_string())
                }
                None => Body::empty(),
            };
            app.oneshot(builder.body(body).unwrap()).await.unwrap()
        }
    };

    // Unknown product, unknown supplier, and a product without that relation are 404.
    for (product_id, supplier_id) in [
        (missing_product, supplier),
        (product_with_cost, missing_supplier),
        (product_without_cost, supplier),
    ] {
        let res = patch(
            product_id,
            supplier_id,
            Some(json!({ "is_preferred": true })),
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    // Missing or wrongly typed is_preferred is a 422 problem+json.
    for body in [json!({}), json!({ "is_preferred": "yes" })] {
        let res = patch(product_with_cost, supplier, Some(body)).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            res.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
    }

    // An absent/invalid JSON body uses the shared rejection convention.
    let res = patch(product_with_cost, supplier, None).await;
    assert!(
        res.status() == StatusCode::BAD_REQUEST
            || res.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unexpected empty-body status: {}",
        res.status()
    );
    assert_eq!(
        res.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );

    // Rejections leave the stored row unchanged.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/products/{product_with_cost}/supplier-costs"
                ))
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let items = json_body(res).await;
    assert_eq!(items[0]["is_preferred"], false);

    // Unauthenticated PATCH is 401.
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!(
                    "/api/v1/products/{product_with_cost}/supplier-costs/{supplier}"
                ))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "is_preferred": true }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}
