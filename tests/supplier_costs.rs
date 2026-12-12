//! Integration tests for per-supplier product cost history (S1, S2, S3).

mod common;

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

    // Draft and cancelled purchases must never touch product_supplier_costs.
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
async fn migration_0021_backfill_matches_runtime_upsert_semantics(pool: PgPool) {
    let (actor, _) = seed_user(&pool, "backfill_owner", Role::Owner).await;
    let method_id = seed_cash_method(&pool).await;
    let product_id = seed_product(&pool, "Yerba Mate 1kg", Some(dec!(100.00))).await;
    let sup_a = seed_supplier(&pool, "Sup A").await;
    let sup_b = seed_supplier(&pool, "Sup B").await;

    // Sequence for sup_a: 100 -> 100 -> 125 -> 125 -> 0 (bonus)
    let _p1 =
        complete_single_line_purchase(&pool, actor, sup_a, product_id, dec!(100.00), method_id)
            .await;
    let _p2 =
        complete_single_line_purchase(&pool, actor, sup_a, product_id, dec!(100.00), method_id)
            .await;
    let _p3 =
        complete_single_line_purchase(&pool, actor, sup_a, product_id, dec!(125.00), method_id)
            .await;
    let _p4 =
        complete_single_line_purchase(&pool, actor, sup_a, product_id, dec!(125.00), method_id)
            .await;
    let _p5_zero =
        complete_single_line_purchase(&pool, actor, sup_a, product_id, dec!(0.00), method_id).await;

    // Sequence for sup_b: single purchase at 110
    let _pb =
        complete_single_line_purchase(&pool, actor, sup_b, product_id, dec!(110.00), method_id)
            .await;

    // Capture runtime state before wiping and re-running the migration SQL.
    let before = organox::catalog::service::list_product_supplier_costs(&pool, product_id)
        .await
        .expect("before");
    assert_eq!(before.len(), 2);

    // Wipe table and execute the exact backfill CTE from migration 0021.
    sqlx::query("DELETE FROM public.product_supplier_costs")
        .execute(&pool)
        .await
        .expect("wipe");

    let migration_sql = include_str!("../migrations/0021_add_product_supplier_costs.up.sql");
    let backfill_sql = migration_sql
        .split("WITH ordered AS (")
        .nth(1)
        .expect("backfill CTE present");
    let full_backfill = format!("WITH ordered AS ({backfill_sql}");
    sqlx::query(sqlx::AssertSqlSafe(full_backfill))
        .execute(&pool)
        .await
        .expect("run backfill");

    let after = organox::catalog::service::list_product_supplier_costs(&pool, product_id)
        .await
        .expect("after");
    assert_eq!(after.len(), before.len());

    for (b, a) in before.iter().zip(after.iter()) {
        assert_eq!(a.supplier_id, b.supplier_id);
        assert_eq!(a.current_cost, b.current_cost);
        assert_eq!(a.previous_cost, b.previous_cost);
        assert_eq!(a.current_cost_updated_at, b.current_cost_updated_at);
        assert_eq!(a.last_purchase_id, b.last_purchase_id);
    }
}

#[sqlx::test]
async fn migration_0021_backfill_replays_runs_and_breaks_ties_by_purchase_id(pool: PgPool) {
    use sqlx::Row;

    let (actor, _) = seed_user(&pool, "backfill_tie_owner", Role::Owner).await;
    let product_id = seed_product(&pool, "Tie Product", Some(dec!(10.00))).await;
    let supplier_id = seed_supplier(&pool, "Tie Supplier").await;

    // Rows 03/04 and 08/09 share completed_at timestamps; backfill breaks ties by purchase_id ASC.
    let lines = [
        ("03", dec!(11.00), "2026-01-03 10:00:00+00"),
        ("04", dec!(12.00), "2026-01-03 10:00:00+00"),
        ("05", dec!(10.00), "2026-01-04 10:00:00+00"),
        ("06", dec!(0.00), "2026-01-05 10:00:00+00"),
        ("08", dec!(14.00), "2026-01-07 10:00:00+00"),
        ("09", dec!(15.00), "2026-01-07 10:00:00+00"),
    ];
    for (suffix, unit_cost, completed_at) in lines {
        let pid = Uuid::parse_str(&format!("40000000-0000-0000-0000-0000000000{suffix}")).unwrap();
        let iid = Uuid::parse_str(&format!("50000000-0000-0000-0000-0000000000{suffix}")).unwrap();
        sqlx::query(
            "INSERT INTO purchases (id, status, supplier_id, total, created_by, purchase_date)
             VALUES ($1, 'draft', $2, $3, $4, '2026-01-01')",
        )
        .bind(pid)
        .bind(supplier_id)
        .bind(unit_cost)
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO purchase_items (id, purchase_id, product_id, quantity, unit_cost)
             VALUES ($1, $2, $3, 1, $4)",
        )
        .bind(iid)
        .bind(pid)
        .bind(product_id)
        .bind(unit_cost)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE purchases SET status = 'completed', supplier_name = 'Tie Supplier',
             completed_by = $2, completed_at = $3::timestamptz WHERE id = $1",
        )
        .bind(pid)
        .bind(actor)
        .bind(completed_at)
        .execute(&pool)
        .await
        .unwrap();
    }

    sqlx::query("DELETE FROM public.product_supplier_costs")
        .execute(&pool)
        .await
        .unwrap();
    let migration_sql = include_str!("../migrations/0021_add_product_supplier_costs.up.sql");
    let backfill_sql = migration_sql
        .split("WITH ordered AS (")
        .nth(1)
        .expect("backfill CTE");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH ordered AS ({backfill_sql}"
    )))
    .execute(&pool)
    .await
    .unwrap();

    let row = sqlx::query(
        "SELECT current_cost, previous_cost, current_cost_updated_at, last_purchase_id
         FROM public.product_supplier_costs WHERE product_id = $1 AND supplier_id = $2",
    )
    .bind(product_id)
    .bind(supplier_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row.try_get::<Decimal, _>("current_cost").unwrap(),
        dec!(15.00)
    );
    assert_eq!(
        row.try_get::<Option<Decimal>, _>("previous_cost").unwrap(),
        Some(dec!(14.00))
    );
    assert_eq!(
        row.try_get::<chrono::DateTime<chrono::Utc>, _>("current_cost_updated_at")
            .unwrap()
            .to_rfc3339(),
        "2026-01-07T10:00:00+00:00"
    );
    assert_eq!(
        row.try_get::<Uuid, _>("last_purchase_id").unwrap(),
        Uuid::parse_str("40000000-0000-0000-0000-000000000009").unwrap()
    );
}
