//! Purchase returns (supplier returns) HTTP & concurrency integration tests.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{app, test_password};
use organox::auth::model::Role;
use organox::auth::repository::{self as auth_repo, NewUser};
use organox::auth::{password, validation};
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{
    self as catalog, CreateProductInput, RecordMovementInput, UpdateProductInput,
};
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use organox::purchases::model::PurchasePaymentInput;
use organox::purchases::service as purchases;
use organox::supplier_accounts::repository as supplier_accounts;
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

async fn call_json(
    app: &axum::Router,
    cookie: Option<&str>,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header("cookie", cookie);
    }
    let req = match body {
        Some(payload) => builder
            .header("content-type", "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("JSON body")
    };
    (status, json)
}

async fn seed_product(pool: &PgPool, name: &str) -> Uuid {
    catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: None,
            price: Some(dec!(50.00)),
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

async fn complete_purchase(
    pool: &PgPool,
    actor: Uuid,
    supplier_id: Uuid,
    items: &[(Uuid, Decimal, Decimal)],
    wallet_payments: &[(Uuid, Decimal)],
    on_account: Decimal,
) -> Uuid {
    let (draft_id, _) = purchases::open_draft(pool, actor).await.expect("draft");
    purchases::set_supplier(pool, draft_id, Some(supplier_id))
        .await
        .expect("set supplier");
    for &(product_id, qty, unit_cost) in items {
        purchases::add_item(pool, draft_id, product_id, qty, unit_cost)
            .await
            .expect("add item");
    }
    let payment_inputs: Vec<PurchasePaymentInput> = wallet_payments
        .iter()
        .map(|&(payment_method_id, amount)| PurchasePaymentInput {
            payment_method_id,
            amount,
            reference_number: None,
            note: None,
        })
        .collect();
    purchases::complete(pool, draft_id, actor, &payment_inputs, on_account, None)
        .await
        .expect("complete purchase");
    draft_id
}

#[sqlx::test]
async fn unauthenticated_requests_return_401(pool: PgPool) {
    let app = app(pool);
    let id = Uuid::now_v7();

    let (status_get, _) = call_json(
        &app,
        None,
        "GET",
        &format!("/api/v1/purchases/{id}/returns"),
        None,
    )
    .await;
    assert_eq!(status_get, StatusCode::UNAUTHORIZED);

    let (status_post, _) = call_json(
        &app,
        None,
        "POST",
        &format!("/api/v1/purchases/{id}/returns"),
        Some(json!({ "reason": "Damaged", "items": [] })),
    )
    .await;
    assert_eq!(status_post, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn cash_purchase_multi_tender_returns_split_proportionally_and_restore_wallets(pool: PgPool) {
    let (actor, pw) = seed_user(&pool, "ret-cash", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-cash", &pw).await;

    let supplier = seed_supplier(&pool, "MultiTender Supplier").await;
    let product = seed_product(&pool, "Olive Oil").await;
    let (w1, m1) = seed_wallet_and_method(&pool, "Cash Box", "Cash").await;
    let (w2, m2) = seed_wallet_and_method(&pool, "Bank A", "Transfer A").await;
    let (w3, m3) = seed_wallet_and_method(&pool, "Bank B", "Transfer B").await;

    // Total 150.00 split across 3 tenders (15 + 45 + 90 = 150).
    let purchase_id = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(10), dec!(15.00))],
        &[(m1, dec!(15.00)), (m2, dec!(45.00)), (m3, dec!(90.00))],
        dec!(0.00),
    )
    .await;

    // GET summary before any returns.
    let (status, summary) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["purchase_total"], "150.00");
    assert_eq!(summary["returned_total"], "0.00");
    assert_eq!(summary["returnable_total"], "150.00");
    assert_eq!(summary["purchase_outstanding"], "0.00");
    assert_eq!(summary["wallet_refundable_capacity"], "150.00");
    assert_eq!(summary["items"][0]["returnable_quantity"], "10");

    // Return #1: 3 units = 45.00 via wallet_refund.
    let (status, ret1) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Broken bottles",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "3" }],
            "idempotency_key": "ret-1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(ret1["total"], "45.00");
    assert_eq!(ret1["debt_cancelled"], "0.00");
    assert_eq!(ret1["credit_granted"], "0.00");
    assert_eq!(ret1["surplus_mode"], "wallet_refund");
    assert_eq!(
        ret1["operator"],
        json!({ "id": actor.to_string(), "display_name": "ret-cash" })
    );
    assert_eq!(ret1["operator"].as_object().unwrap().len(), 2);
    assert_eq!(ret1["items"][0]["unit_cost"], "15.00");
    assert_eq!(ret1["items"][0]["subtotal"], "45.00");
    assert_eq!(ret1["refunds"].as_array().unwrap().len(), 3);

    // Stock decreased 10 -> 7 with `purchase_return` movement carrying frozen unit_cost.
    let stock = catalog::get_product(&pool, product).await.unwrap().stock;
    assert_eq!(stock, Some(dec!(7)));
    let moves = catalog::list_movements(&pool, product, 10).await.unwrap();
    assert_eq!(moves[0].reason, MovementReason::PurchaseReturn);
    assert_eq!(moves[0].quantity, dec!(3));
    assert_eq!(moves[0].signed_quantity, dec!(-3));
    assert_eq!(moves[0].unit_cost, Some(dec!(15.00)));
    let return_id: Uuid = ret1["id"].as_str().unwrap().parse().unwrap();
    let source: (Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT sale_id, purchase_id, credit_note_id, purchase_return_id \
         FROM stock_movements WHERE reason = 'purchase_return'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(source, (None, None, None, Some(return_id)));

    // The movements API reports the purchase return and the purchase.
    let (status, moves) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/products/{product}/movements"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rows = moves.as_array().unwrap();
    let returned = rows
        .iter()
        .find(|row| row["reason"] == "purchase_return")
        .expect("purchase_return movement");
    assert_eq!(
        returned["source"],
        json!({
            "kind": "purchase_return",
            "id": return_id.to_string(),
            "purchase_id": purchase_id.to_string(),
        })
    );
    let bought = rows
        .iter()
        .find(|row| row["reason"] == "purchase")
        .expect("purchase movement");
    assert_eq!(
        bought["source"],
        json!({ "kind": "purchase", "id": purchase_id.to_string() })
    );

    // Replay with same idempotency key returns 200 and writes nothing new.
    let (status_replay, replay) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Broken bottles",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "3" }],
            "idempotency_key": "ret-1"
        })),
    )
    .await;
    assert_eq!(status_replay, StatusCode::OK);
    assert_eq!(replay["id"], ret1["id"]);
    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(7))
    );

    // Return #2: remaining 7 units = 105.00 -> recovers exact full wallet balances.
    let (status, ret2) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Rest of lot recalled",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "7" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(ret2["total"], "105.00");

    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(0))
    );
    assert_eq!(
        payments::get_wallet(&pool, w1).await.unwrap().balance,
        dec!(0.00)
    );
    assert_eq!(
        payments::get_wallet(&pool, w2).await.unwrap().balance,
        dec!(0.00)
    );
    assert_eq!(
        payments::get_wallet(&pool, w3).await.unwrap().balance,
        dec!(0.00)
    );

    // Trying to return 1 more unit is refused with 409.
    let (status_over, err) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Too late",
            "items": [{ "product_id": product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status_over, StatusCode::CONFLICT);
    assert!(err["detail"].as_str().unwrap().contains("0 left to return"));
}

#[sqlx::test]
async fn supplier_credit_surplus_applies_to_next_purchase_and_blocks_wallet_refund_on_credit_paid_purchase(
    pool: PgPool,
) {
    let (actor, pw) = seed_user(&pool, "ret-credit", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-credit", &pw).await;

    let supplier = seed_supplier(&pool, "Credit Supplier").await;
    let product = seed_product(&pool, "Coffee Beans").await;
    let (wallet, method) = seed_wallet_and_method(&pool, "Main Bank", "Wire").await;

    // Purchase #1: 10 @ 20.00 = 200.00 paid cash.
    let p1 = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(10), dec!(20.00))],
        &[(method, dec!(200.00))],
        dec!(0.00),
    )
    .await;

    // Return 4 units (80.00) as supplier_credit.
    let (status, ret) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{p1}/returns"),
        Some(json!({
            "reason": "Keep as credit for next order",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "4" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(ret["total"], "80.00");
    assert_eq!(ret["debt_cancelled"], "0.00");
    assert_eq!(ret["credit_granted"], "80.00");
    assert_eq!(ret["refunds"].as_array().unwrap().len(), 0);

    // Wallet untouched (-200.00); supplier account has balance -80, unapplied_credit 80.
    assert_eq!(
        payments::get_wallet(&pool, wallet).await.unwrap().balance,
        dec!(-200.00)
    );
    let pos = supplier_accounts::account_position(&pool, supplier)
        .await
        .unwrap();
    assert_eq!(pos.balance, dec!(-80.00));
    assert_eq!(pos.available_credit, dec!(80.00));
    assert_eq!(pos.outstanding_total, dec!(0.00));
    assert!(pos.is_consistent());

    // Purchase #2: 4 @ 20.00 = 80.00 fully on account -> auto-covered 100% by the 80.00 return credit!
    let p2 = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(4), dec!(20.00))],
        &[],
        dec!(80.00),
    )
    .await;

    let pos2 = supplier_accounts::account_position(&pool, supplier)
        .await
        .unwrap();
    assert_eq!(pos2.balance, dec!(0.00));
    assert_eq!(pos2.available_credit, dec!(0.00));
    assert_eq!(pos2.outstanding_total, dec!(0.00));
    assert!(pos2.is_consistent());

    // Purchase #2 was settled entirely with return credit (0 wallet money):
    // returning with wallet_refund MUST fail with 409 and write nothing.
    let (status_bad, err_bad) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{p2}/returns"),
        Some(json!({
            "reason": "Try cash refund on credit-paid purchase",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(status_bad, StatusCode::CONFLICT);
    assert!(
        err_bad["detail"]
            .as_str()
            .unwrap()
            .contains("supplier_credit")
    );
    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(10))
    );

    // Returning p2 with supplier_credit succeeds and restores 40.00 of supplier credit.
    let (status_ok, ret2) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{p2}/returns"),
        Some(json!({
            "reason": "Return back to credit",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(status_ok, StatusCode::CREATED);
    assert_eq!(ret2["credit_granted"], "40.00");

    // Supplier can then refund that 40.00 credit in cash via existing credit-refunds endpoint!
    let (status_cf, cf) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/suppliers/{supplier}/credit-refunds"),
        Some(json!({
            "payment_method_id": method,
            "amount": "40.00",
            "note": "Supplier wired back return credit"
        })),
    )
    .await;
    assert_eq!(status_cf, StatusCode::CREATED);
    assert_eq!(cf["balance"], "0.00");
    assert_eq!(cf["available_credit"], "0.00");
    assert_eq!(
        payments::get_wallet(&pool, wallet).await.unwrap().balance,
        dec!(-160.00)
    );
}

#[sqlx::test]
async fn mixed_on_account_purchase_cancels_debt_first_then_settles_surplus_by_mode(pool: PgPool) {
    let (actor, pw) = seed_user(&pool, "ret-mixed", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-mixed", &pw).await;

    let supplier = seed_supplier(&pool, "Mixed Supplier").await;
    let product = seed_product(&pool, "Sugar").await;
    let (wallet, method) = seed_wallet_and_method(&pool, "Till", "Cash").await;

    // Purchase A: 10 @ 10.00 = 100.00 -> 40.00 cash + 60.00 on account.
    let pa = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(10), dec!(10.00))],
        &[(method, dec!(40.00))],
        dec!(60.00),
    )
    .await;

    // Return 8 units (80.00) with wallet_refund -> 60.00 cancels debt, 20.00 refunded to wallet.
    let (status, ret_a) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{pa}/returns"),
        Some(json!({
            "reason": "Torn bags",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "8" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(ret_a["total"], "80.00");
    assert_eq!(ret_a["debt_cancelled"], "60.00");
    assert_eq!(ret_a["credit_granted"], "0.00");
    assert_eq!(ret_a["refunds"][0]["amount"], "20.00");
    assert_eq!(
        payments::get_wallet(&pool, wallet).await.unwrap().balance,
        dec!(-20.00)
    );

    let (st_acc, acc) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/suppliers/{supplier}/account"),
        None,
    )
    .await;
    assert_eq!(st_acc, StatusCode::OK);
    assert_eq!(acc["balance"], "0.00");
    assert_eq!(acc["outstanding_total"], "0.00");
    assert_eq!(acc["entries"].as_array().unwrap().len(), 4);
    assert_eq!(acc["entries"][0]["kind"], "purchase_charge");
    assert_eq!(acc["entries"][1]["kind"], "payment");
    assert_eq!(acc["entries"][2]["kind"], "purchase_return");
    assert_eq!(acc["entries"][2]["purchase_return_id"], ret_a["id"]);
    assert_eq!(acc["entries"][3]["kind"], "return_refund");
    assert_eq!(acc["entries"][3]["purchase_return_id"], ret_a["id"]);

    // Purchase B: 10 @ 10.00 = 100.00 -> 40.00 cash + 60.00 on account.
    let pb = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(10), dec!(10.00))],
        &[(method, dec!(40.00))],
        dec!(60.00),
    )
    .await;

    // Return 8 units (80.00) with supplier_credit -> 60.00 cancels debt, 20.00 supplier credit.
    let (status, ret_b) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{pb}/returns"),
        Some(json!({
            "reason": "Credit remainder",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "8" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(ret_b["debt_cancelled"], "60.00");
    assert_eq!(ret_b["credit_granted"], "20.00");
    assert_eq!(ret_b["refunds"].as_array().unwrap().len(), 0);

    let pos = supplier_accounts::account_position(&pool, supplier)
        .await
        .unwrap();
    assert_eq!(pos.balance, dec!(-20.00));
    assert_eq!(pos.available_credit, dec!(20.00));
    assert_eq!(pos.outstanding_total, dec!(0.00));
    assert!(pos.is_consistent());
}

#[sqlx::test]
async fn stock_check_zero_cost_lines_inactive_supplier_and_validation_guards_hold(pool: PgPool) {
    let (actor, pw) = seed_user(&pool, "ret-guards", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-guards", &pw).await;

    let supplier = seed_supplier(&pool, "Guard Supplier").await;
    let p_regular = seed_product(&pool, "Flour").await;
    let p_promo = seed_product(&pool, "Promo Sample").await;
    let p_other = seed_product(&pool, "Not On Purchase").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    // Draft purchase cannot be returned (409).
    let (draft_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    let (st_draft, _) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{draft_id}/returns"),
        Some(json!({
            "reason": "Draft return",
            "items": [{ "product_id": p_regular, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(st_draft, StatusCode::CONFLICT);
    purchases::cancel(&pool, draft_id).await.unwrap();

    // Unknown purchase -> 404.
    let (st_404, _) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{}/returns", Uuid::now_v7()),
        None,
    )
    .await;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    // Completed purchase with regular (10 @ 10.00) + promo zero-cost (5 @ 0.00).
    let purchase_id = complete_purchase(
        &pool,
        actor,
        supplier,
        &[
            (p_regular, dec!(10), dec!(10.00)),
            (p_promo, dec!(5), dec!(0.00)),
        ],
        &[(method, dec!(100.00))],
        dec!(0.00),
    )
    .await;

    // Validation 422 cases: empty items, duplicate product, unknown product, bad precision.
    for payload in [
        json!({ "reason": "Empty", "items": [] }),
        json!({ "reason": "Dup", "items": [
            { "product_id": p_regular, "quantity": "1" },
            { "product_id": p_regular, "quantity": "1" }
        ] }),
        json!({ "reason": "Wrong product", "items": [{ "product_id": p_other, "quantity": "1" }] }),
        json!({ "reason": "Too precise", "items": [{ "product_id": p_regular, "quantity": "1.1234" }] }),
        json!({ "reason": "Blank key", "idempotency_key": "   ", "items": [{ "product_id": p_regular, "quantity": "1" }] }),
    ] {
        let (st, _) = call_json(
            &app,
            Some(&cookie),
            "POST",
            &format!("/api/v1/purchases/{purchase_id}/returns"),
            Some(payload),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    }

    // Consume 7 units of p_regular (3 left in stock). Returning 4 must fail 409 (insufficient stock).
    catalog::record_movement(
        &pool,
        RecordMovementInput {
            product_id: p_regular,
            reason: MovementReason::Sale,
            quantity: dec!(7),
            unit_cost: None,
            note: Some("sold".into()),
            actor_id: actor,
        },
    )
    .await
    .unwrap();

    let (st_stock, err_stock) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Too many units",
            "items": [{ "product_id": p_regular, "quantity": "4" }]
        })),
    )
    .await;
    assert_eq!(st_stock, StatusCode::CONFLICT);
    assert!(
        err_stock["detail"]
            .as_str()
            .unwrap()
            .contains("insufficient stock")
    );
    assert_eq!(
        catalog::get_product(&pool, p_regular).await.unwrap().stock,
        Some(dec!(3))
    );

    // Zero-cost promotional line returns cleanly with total 0.00 and no wallet/account rows.
    let (st_zero, ret_zero) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Return promo units",
            "items": [{ "product_id": p_promo, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(st_zero, StatusCode::CREATED);
    assert_eq!(ret_zero["total"], "0.00");
    assert_eq!(ret_zero["debt_cancelled"], "0.00");
    assert_eq!(ret_zero["credit_granted"], "0.00");
    assert_eq!(ret_zero["refunds"].as_array().unwrap().len(), 0);
    assert_eq!(
        catalog::get_product(&pool, p_promo).await.unwrap().stock,
        Some(dec!(3))
    );

    // Deactivate supplier (balance == 0 && available_credit == 0 -> allowed).
    // Both supplier_credit and wallet_refund succeed on historical purchases
    // even after supplier deactivation (avoiding the credit-paid return dead-end).
    suppliers::deactivate_supplier(&pool, supplier)
        .await
        .unwrap();

    let (st_inact, ret_inact) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Credit on inactive supplier",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": p_regular, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(
        st_inact,
        StatusCode::CREATED,
        "inactive credit return: {ret_inact}"
    );
    assert_eq!(ret_inact["credit_granted"], "10.00");

    let (st_wal, _) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Cash refund on inactive supplier",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": p_regular, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(st_wal, StatusCode::CREATED);

    // The reason is optional: omitted or blank both issue the return, and
    // the document reports no reason. (The promo line still has units and
    // stock left; the regular line is exhausted by the cases above.)
    for payload in [
        json!({ "items": [{ "product_id": p_promo, "quantity": "1" }] }),
        json!({ "reason": "   ", "items": [{ "product_id": p_promo, "quantity": "1" }] }),
    ] {
        let (st, ret) = call_json(
            &app,
            Some(&cookie),
            "POST",
            &format!("/api/v1/purchases/{purchase_id}/returns"),
            Some(payload),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{ret}");
        assert!(ret["reason"].is_null(), "{ret}");
    }
}

#[sqlx::test]
async fn concurrent_returns_serialize_on_purchase_and_idempotency_key(pool: PgPool) {
    let (actor, pw) = seed_user(&pool, "ret-race", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-race", &pw).await;

    let supplier = seed_supplier(&pool, "Race Supplier").await;
    let product = seed_product(&pool, "Race Item").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let purchase_id = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(10), dec!(10.00))],
        &[(method, dec!(100.00))],
        dec!(0.00),
    )
    .await;

    // Race 1: two concurrent requests with the same idempotency_key for 4 units.
    let uri = format!("/api/v1/purchases/{purchase_id}/returns");
    let body = json!({
        "reason": "Idempotent race",
        "surplus_mode": "wallet_refund",
        "items": [{ "product_id": product, "quantity": "4" }],
        "idempotency_key": "race-key-1"
    });
    let (r1, r2) = tokio::join!(
        call_json(&app, Some(&cookie), "POST", &uri, Some(body.clone())),
        call_json(&app, Some(&cookie), "POST", &uri, Some(body)),
    );
    let statuses = [r1.0, r2.0];
    assert!(statuses.contains(&StatusCode::CREATED));
    assert!(statuses.contains(&StatusCode::OK));
    assert_eq!(r1.1["id"], r2.1["id"]);
    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(6))
    );

    // Race 2: two concurrent unkeyed requests each trying to return 4 of the remaining 6 units.
    // Exactly one succeeds (201) and one fails (409), leaving 2 units in stock.
    let body2 = json!({
        "reason": "Over-return race",
        "surplus_mode": "wallet_refund",
        "items": [{ "product_id": product, "quantity": "4" }]
    });
    let (c1, c2) = tokio::join!(
        call_json(&app, Some(&cookie), "POST", &uri, Some(body2.clone())),
        call_json(&app, Some(&cookie), "POST", &uri, Some(body2)),
    );
    let c_statuses = [c1.0, c2.0];
    assert!(c_statuses.contains(&StatusCode::CREATED));
    assert!(c_statuses.contains(&StatusCode::CONFLICT));
    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(2))
    );
}

#[sqlx::test]
async fn manual_stock_movement_rejects_purchase_return_reason(pool: PgPool) {
    let (actor, pw) = seed_user(&pool, "ret-manual", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-manual", &pw).await;

    let product = seed_product(&pool, "Manual Guard Item").await;
    catalog::record_movement(
        &pool,
        RecordMovementInput {
            product_id: product,
            reason: MovementReason::Purchase,
            quantity: dec!(5),
            unit_cost: Some(dec!(10.00)),
            note: Some("seed".into()),
            actor_id: actor,
        },
    )
    .await
    .unwrap();

    let (status, body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/products/{product}/movements"),
        Some(json!({
            "reason": "purchase_return",
            "quantity": "1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body["detail"].as_str().unwrap().contains("purchase_return"));
    assert_eq!(
        catalog::get_product(&pool, product).await.unwrap().stock,
        Some(dec!(5))
    );
}

#[sqlx::test]
async fn rounding_drift_ceiling_rejects_return_exceeding_purchase_total(pool: PgPool) {
    let (actor, pw) = seed_user(&pool, "ret-round", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-round", &pw).await;

    let supplier = seed_supplier(&pool, "Rounding Supplier").await;
    let product = seed_product(&pool, "Fractional Grain").await;
    assign_gram_unit(&pool, product).await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    // 1.000 unit at 1.00 = 1.00 total. Returning 0.335 x 3 rounds each return
    // to 0.34 (0.34 + 0.34 + 0.34 = 1.02 > 1.00), so the third return must be
    // refused with 409 naming the remaining money allowance (0.32).
    let purchase_id = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(1.000), dec!(1.00))],
        &[(method, dec!(1.00))],
        dec!(0.00),
    )
    .await;

    for i in 1..=2 {
        let (st, ret) = call_json(
            &app,
            Some(&cookie),
            "POST",
            &format!("/api/v1/purchases/{purchase_id}/returns"),
            Some(json!({
                "reason": format!("Partial {i}"),
                "surplus_mode": "wallet_refund",
                "items": [{ "product_id": product, "quantity": "0.335" }]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(ret["total"], "0.34");
    }

    // 0.330 units left (0.33 > 0.32 remaining money allowance): refused with 409.
    let (st_over, err) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Crosses money ceiling",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "0.330" }]
        })),
    )
    .await;
    assert_eq!(st_over, StatusCode::CONFLICT);
    assert!(err["detail"].as_str().unwrap().contains("0.32"));
}

#[sqlx::test]
async fn concurrent_purchase_return_and_supplier_payment_allocation_do_not_deadlock(pool: PgPool) {
    let (actor, pw) = seed_user(&pool, "ret-nodeadlock", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-nodeadlock", &pw).await;

    let supplier = seed_supplier(&pool, "Deadlock Proof Supplier").await;
    let product = seed_product(&pool, "Bolt").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Bank", "Wire").await;

    // 10 @ 10.00 = 100.00 fully on account.
    let purchase_id = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(10), dec!(10.00))],
        &[],
        dec!(100.00),
    )
    .await;

    // Race a 40.00 supplier return (supplier_credit) against a 50.00 supplier
    // payment allocated to the SAME purchase: because purchase_returns locks
    // `purchases` FOR NO KEY UPDATE (compatible with FK `FOR KEY SHARE`), both
    // serialize cleanly without a 40P01 deadlock and preserve the ledger
    // invariant (`balance + U == outstanding_total + adjustments`).
    let ret_uri = format!("/api/v1/purchases/{purchase_id}/returns");
    let pay_uri = format!("/api/v1/suppliers/{supplier}/payments");
    let (ret_res, pay_res) = tokio::join!(
        call_json(
            &app,
            Some(&cookie),
            "POST",
            &ret_uri,
            Some(json!({
                "reason": "Concurrent return",
                "surplus_mode": "supplier_credit",
                "items": [{ "product_id": product, "quantity": "4" }]
            })),
        ),
        call_json(
            &app,
            Some(&cookie),
            "POST",
            &pay_uri,
            Some(json!({
                "payment_method_id": method,
                "amount": "50.00",
                "allocations": [{ "purchase_id": purchase_id, "amount": "50.00" }]
            })),
        ),
    );

    assert_eq!(
        ret_res.0,
        StatusCode::CREATED,
        "return failed: {:?}",
        ret_res
    );
    assert_eq!(
        pay_res.0,
        StatusCode::CREATED,
        "payment failed: {:?}",
        pay_res
    );

    let pos = supplier_accounts::account_position(&pool, supplier)
        .await
        .unwrap();
    assert_eq!(pos.balance, dec!(10.00));
    assert_eq!(pos.available_credit, dec!(0.00));
    assert_eq!(pos.outstanding_total, dec!(10.00));
    assert!(pos.is_consistent());
}

#[sqlx::test(migrations = "./migrations")]
async fn purchase_return_rejects_quantity_above_numeric_ceiling_with_422(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "owner", Role::Owner).await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let product = seed_product(&pool, "Flour").await;
    let supplier = seed_supplier(&pool, "Mill").await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "owner", &password).await;

    let (draft, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, draft, Some(supplier))
        .await
        .unwrap();
    purchases::add_item(&pool, draft, product, dec!(5), dec!(10.00))
        .await
        .unwrap();
    purchases::complete(
        &pool,
        draft,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: method,
            amount: dec!(50.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap();

    let (status, _) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{draft}/returns"),
        Some(json!({
            "reason": "Too large",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1000000000" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn refunded_supplier_payment_does_not_back_future_purchase_or_misroute_return_refund(
    pool: PgPool,
) {
    let (actor, password) = seed_user(&pool, "owner", Role::Owner).await;
    let (cash_wallet, cash_method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let (bank_wallet, bank_method) = seed_wallet_and_method(&pool, "Bank", "Transfer").await;
    let product = seed_product(&pool, "Flour").await;
    let supplier = seed_supplier(&pool, "Mill").await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "owner", &password).await;

    // 1. Payment 1: $100 Cash (Wallet A), unallocated advance.
    let (status, body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/suppliers/{supplier}/payments"),
        Some(json!({
            "payment_method_id": cash_method,
            "amount": "100.00",
            "allocations": []
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "payment 1: {body}");

    // 2. Refund $100 of unapplied supplier credit back into Cash (Wallet A).
    let (status, body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/suppliers/{supplier}/credit-refunds"),
        Some(json!({
            "payment_method_id": cash_method,
            "amount": "100.00",
            "note": "Supplier returned advance"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "refund: {body}");

    // 3. Payment 2: $50 Transfer (Wallet B), unallocated advance.
    let (status, body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/suppliers/{supplier}/payments"),
        Some(json!({
            "payment_method_id": bank_method,
            "amount": "50.00",
            "allocations": []
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "payment 2: {body}");

    // 4. Complete an on-account purchase for $50; apply_available_credit must
    //    allocate from Payment 2 (Bank / Wallet B), never refunded Payment 1.
    let (purchase_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, purchase_id, Some(supplier))
        .await
        .unwrap();
    purchases::add_item(&pool, purchase_id, product, dec!(1), dec!(50.00))
        .await
        .unwrap();
    purchases::complete(&pool, purchase_id, actor, &[], dec!(50.00), None)
        .await
        .unwrap();

    // 5. Return the $50 purchase for wallet_refund — refund must enter Bank
    //    (Wallet B), leaving Cash (Wallet A) untouched at $0.
    let (status, body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Damaged goods",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "return: {body}");

    let refunds = body["refunds"].as_array().expect("refunds array");
    assert_eq!(refunds.len(), 1, "expected one refund leg: {body}");
    assert_eq!(
        refunds[0]["payment_method_id"].as_str(),
        Some(bank_method.to_string().as_str()),
        "purchase return refunded wrong payment method: {body}"
    );

    let cash_balance: Decimal =
        sqlx::query_scalar("SELECT balance FROM ledger_wallet_balances WHERE wallet_id = $1")
            .bind(cash_wallet)
            .fetch_one(&pool)
            .await
            .unwrap();
    let bank_balance: Decimal =
        sqlx::query_scalar("SELECT balance FROM ledger_wallet_balances WHERE wallet_id = $1")
            .bind(bank_wallet)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(cash_balance, Decimal::ZERO);
    assert_eq!(bank_balance, Decimal::ZERO);
}

#[sqlx::test(migrations = "./migrations")]
async fn refunded_supplier_purchase_return_credit_does_not_block_later_wallet_refund(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "owner", Role::Owner).await;
    let (_cash_wallet, cash_method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let (bank_wallet, bank_method) = seed_wallet_and_method(&pool, "Bank", "Transfer").await;
    let product = seed_product(&pool, "Flour").await;
    let supplier = seed_supplier(&pool, "Mill Return Credit").await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "owner", &password).await;

    // 1. Seed a $100 purchase_return_credit (no wallet backing) by completing a
    //    cash purchase and returning it with surplus_mode = "supplier_credit".
    let (p0, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, p0, Some(supplier))
        .await
        .unwrap();
    purchases::add_item(&pool, p0, product, dec!(2), dec!(50.00))
        .await
        .unwrap();
    purchases::complete(
        &pool,
        p0,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: cash_method,
            amount: dec!(100.00),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap();

    let (status, body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{p0}/returns"),
        Some(json!({
            "reason": "Grant return credit",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "grant return credit: {body}");

    // 2. Refund the $100 purchase_return_credit via Cash.
    let (status, body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/suppliers/{supplier}/credit-refunds"),
        Some(json!({
            "payment_method_id": cash_method,
            "amount": "100.00",
            "note": "Supplier settled return credit in cash"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "refund return credit: {body}");

    // 3. Record Payment 2 ($50, Bank / Wallet B), unallocated advance.
    let (status, body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/suppliers/{supplier}/payments"),
        Some(json!({
            "payment_method_id": bank_method,
            "amount": "50.00",
            "allocations": []
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "payment 2: {body}");

    // 4. Complete an on-account purchase for $50. Before this fix,
    //    apply_available_credit would allocate from the refunded
    //    purchase_return_credit (which has no wallet) instead of Payment 2.
    let (p1, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, p1, Some(supplier))
        .await
        .unwrap();
    purchases::add_item(&pool, p1, product, dec!(1), dec!(50.00))
        .await
        .unwrap();
    purchases::complete(&pool, p1, actor, &[], dec!(50.00), None)
        .await
        .unwrap();

    // 5. Return p1 with wallet_refund: must succeed (201) and refund into Bank
    //    (Wallet B), instead of failing with 422 InsufficientWalletRefundCapacity.
    let (status, body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{p1}/returns"),
        Some(json!({
            "reason": "Return second purchase",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "return p1: {body}");

    let refunds = body["refunds"].as_array().expect("refunds array");
    assert_eq!(refunds.len(), 1, "expected one refund leg: {body}");
    assert_eq!(
        refunds[0]["payment_method_id"].as_str(),
        Some(bank_method.to_string().as_str()),
        "expected refund into Bank: {body}"
    );
    assert_eq!(
        refunds[0]["wallet_id"].as_str(),
        Some(bank_wallet.to_string().as_str())
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn purchase_returns_match_per_line_half_away_from_zero_rounding_across_two_midpoint_items(
    pool: PgPool,
) {
    let (actor, password) = seed_user(&pool, "owner", Role::Owner).await;
    let (_cash_wallet, cash_method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let p_a = seed_product(&pool, "Spice A").await;
    let p_b = seed_product(&pool, "Spice B").await;
    assign_gram_unit(&pool, p_a).await;
    assign_gram_unit(&pool, p_b).await;
    let supplier = seed_supplier(&pool, "Midpoint Spice Co").await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "owner", &password).await;

    // Two 0.500 * 1.01 = 0.505 lines -> 0.51 + 0.51 = 1.02 total.
    let (purchase_id, _) = purchases::open_draft(&pool, actor).await.unwrap();
    purchases::set_supplier(&pool, purchase_id, Some(supplier))
        .await
        .unwrap();
    purchases::add_item(&pool, purchase_id, p_a, dec!(0.500), dec!(1.01))
        .await
        .unwrap();
    purchases::add_item(&pool, purchase_id, p_b, dec!(0.500), dec!(1.01))
        .await
        .unwrap();
    purchases::complete(
        &pool,
        purchase_id,
        actor,
        &[PurchasePaymentInput {
            payment_method_id: cash_method,
            amount: dec!(1.02),
            reference_number: None,
            note: None,
        }],
        Decimal::ZERO,
        None,
    )
    .await
    .unwrap();

    // Returning each item in its own purchase return sums cleanly to 0.51 + 0.51 = 1.02
    // without cross-line rounding drift.
    let (s1, b1) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Return A",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": p_a, "quantity": "0.500" }]
        })),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED, "return 1: {b1}");
    assert_eq!(b1["items"][0]["subtotal"], "0.51");
    assert_eq!(b1["total"], "0.51");

    let (s2, b2) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Return B",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": p_b, "quantity": "0.500" }]
        })),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED, "return 2: {b2}");
    assert_eq!(b2["items"][0]["subtotal"], "0.51");
    assert_eq!(b2["total"], "0.51");
}

#[sqlx::test]
async fn supplier_credit_return_auto_allocates_fifo_against_other_open_purchases(pool: PgPool) {
    let (actor, pw) = seed_user(&pool, "ret-fifo", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-fifo", &pw).await;

    let supplier = seed_supplier(&pool, "FIFO Credit Supplier").await;
    let product = seed_product(&pool, "Tea Box").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Main Cash", "Cash").await;

    // Older open on-account purchase p_open: 2 @ 30.00 = 60.00 on account.
    let p_open = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(2), dec!(30.00))],
        &[],
        dec!(60.00),
    )
    .await;
    let mut tx = pool.begin().await.expect("begin backdate tx");
    sqlx::query("ALTER TABLE purchases DISABLE TRIGGER purchases_prevent_closed_mutation")
        .execute(&mut *tx)
        .await
        .expect("disable immutability trigger");
    sqlx::query("UPDATE purchases SET completed_at = now() - interval '2 hours' WHERE id = $1")
        .bind(p_open)
        .execute(&mut *tx)
        .await
        .expect("backdate p_open");
    sqlx::query("ALTER TABLE purchases ENABLE TRIGGER purchases_prevent_closed_mutation")
        .execute(&mut *tx)
        .await
        .expect("enable immutability trigger");
    tx.commit().await.expect("commit backdate tx");

    // Paid purchase p_paid: 5 @ 20.00 = 100.00 paid cash (plus remaining open p_open = 60.00).
    let p_paid = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(5), dec!(20.00))],
        &[(method, dec!(100.00))],
        dec!(0.00),
    )
    .await;

    // Return 2 units (40.00) on p_paid as supplier_credit -> FIFO applies 40.00 to p_open (60 -> 20).
    let (st1, ret1) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{p_paid}/returns"),
        Some(json!({
            "reason": "Partial return applies to open debt",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED, "ret1: {ret1}");
    assert_eq!(ret1["credit_granted"], "40.00");

    let pos1 = supplier_accounts::account_position(&pool, supplier)
        .await
        .unwrap();
    assert_eq!(pos1.balance, dec!(20.00));
    assert_eq!(pos1.outstanding_total, dec!(20.00));
    assert_eq!(pos1.available_credit, Decimal::ZERO);
    assert!(pos1.is_consistent());

    // Return 2 more units (40.00) on p_paid -> 20.00 closes p_open, remaining 20.00 becomes available_credit.
    let (st2, ret2) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{p_paid}/returns"),
        Some(json!({
            "reason": "Second return closes debt and leaves surplus",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED, "ret2: {ret2}");
    assert_eq!(ret2["credit_granted"], "40.00");

    let pos2 = supplier_accounts::account_position(&pool, supplier)
        .await
        .unwrap();
    assert_eq!(pos2.balance, dec!(-20.00));
    assert_eq!(pos2.outstanding_total, Decimal::ZERO);
    assert_eq!(pos2.available_credit, dec!(20.00));
    assert!(pos2.is_consistent());
}

#[sqlx::test]
async fn credit_paid_purchase_can_be_returned_after_supplier_deactivation_and_refunded(
    pool: PgPool,
) {
    let (actor, pw) = seed_user(&pool, "ret-deadend", Role::Manager).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-deadend", &pw).await;

    let supplier = seed_supplier(&pool, "Deactivated Credit Supplier").await;
    let product = seed_product(&pool, "Cocoa").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash Box", "Cash").await;

    // 1. Purchase 1 paid cash ($100), return 2 units ($40) as supplier_credit.
    let p1 = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(5), dec!(20.00))],
        &[(method, dec!(100.00))],
        dec!(0.00),
    )
    .await;
    let (st, _) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{p1}/returns"),
        Some(json!({
            "reason": "Keep as credit",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "2" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 2. Purchase 2 ($40 on account) is 100% settled by that purchase_return_credit -> balance 0, credit 0.
    let p2 = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(2), dec!(20.00))],
        &[],
        dec!(40.00),
    )
    .await;
    let pos_zero = supplier_accounts::account_position(&pool, supplier)
        .await
        .unwrap();
    assert_eq!(pos_zero.balance, Decimal::ZERO);
    assert_eq!(pos_zero.available_credit, Decimal::ZERO);

    // 3. Deactivate supplier (settled account -> allowed).
    suppliers::deactivate_supplier(&pool, supplier)
        .await
        .unwrap();

    // 4. Returning p2 under supplier_credit MUST succeed (avoiding the inactive dead-end).
    let (st_ret, ret_body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{p2}/returns"),
        Some(json!({
            "reason": "Defective credit-paid batch after deactivation",
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(st_ret, StatusCode::CREATED, "return p2: {ret_body}");
    assert_eq!(ret_body["credit_granted"], "20.00");

    // 5. The resulting available_credit can be refunded back to wallet even while inactive.
    let (st_ref, ref_body) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/suppliers/{supplier}/credit-refunds"),
        Some(json!({
            "payment_method_id": method,
            "amount": "20.00",
            "note": "Supplier refunded credit after deactivation"
        })),
    )
    .await;
    assert_eq!(st_ref, StatusCode::CREATED, "refund: {ref_body}");
    assert_eq!(ref_body["balance"], "0.00");
    assert_eq!(ref_body["available_credit"], "0.00");
}

#[sqlx::test]
async fn http_fractional_purchase_return_line_on_whole_unit_product_is_422(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "ret-cash", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "ret-cash", &password).await;
    let supplier = seed_supplier(&pool, "Supplier").await;
    let (_, method) = seed_wallet_and_method(&pool, "Cash Box", "Cash").await;

    let whole = seed_product(&pool, "Bottles").await;
    let purchase_id = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(whole, dec!(2), dec!(50.00))],
        &[(method, dec!(100.00))],
        dec!(0.00),
    )
    .await;

    let (status, detail) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase_id}/returns"),
        Some(json!({
            "reason": "Broken bottles",
            "items": [{ "product_id": whole, "quantity": "1.5" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "detail: {detail}");
    assert!(
        detail["detail"].as_str().unwrap().contains("whole number"),
        "detail: {detail}"
    );
    let view = catalog::get_product(&pool, whole).await.unwrap();
    assert_eq!(view.stock, Some(dec!(2)));
}

// --- Historical return snapshots (S3) -----------------------------------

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
            price: Some(dec!(50.00)),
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

/// Returnable lines, the summary header and issued return items all keep the
/// parent purchase's frozen snapshots after supplier/catalog renames.
#[sqlx::test]
async fn purchase_returns_preserve_parent_purchase_snapshots_after_catalog_renames(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "snap-return", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "snap-return", &password).await;
    let supplier = seed_supplier_with_tax_id(&pool, "Molino Norte", Some("TAX-OLD")).await;
    let product = seed_product_with_sku(&pool, "Flour", Some("SKU-OLD")).await;
    assign_unit_by_code(&pool, product, "g").await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let purchase = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(2), dec!(50.00))],
        &[(method, dec!(100.00))],
        dec!(0.00),
    )
    .await;

    set_supplier_tax_id(&pool, supplier, "TAX-NEW").await;
    update_product_identity(&pool, product, Some("Harina"), Some("SKU-NEW")).await;
    assign_unit_by_code(&pool, product, "unit").await;

    let (status, summary) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{purchase}/returns"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["supplier_tax_id"], "TAX-OLD");
    assert_eq!(summary["items"][0]["product_name"], "Flour");
    assert_eq!(summary["items"][0]["product_sku"], "SKU-OLD");
    assert_eq!(summary["items"][0]["unit_code"], "g");

    let (status, created) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(json!({
            "reason": "Damaged goods",
            "items": [{ "product_id": product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    assert_eq!(created["items"][0]["product_name"], "Flour");
    assert_eq!(created["items"][0]["product_sku"], "SKU-OLD");
    assert_eq!(created["items"][0]["unit_code"], "g");

    let (status, after) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{purchase}/returns"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "after: {after}");
    assert_eq!(after["supplier_tax_id"], "TAX-OLD");
    assert_eq!(after["returns"][0]["items"][0]["product_name"], "Flour");
    assert_eq!(after["returns"][0]["items"][0]["product_sku"], "SKU-OLD");
    assert_eq!(after["returns"][0]["items"][0]["unit_code"], "g");
}

/// A NULL supplier tax ID or product SKU at purchase completion stays null on
/// both the returnable-line view and issued return items after later edits.
#[sqlx::test]
async fn purchase_returns_keep_null_parent_purchase_snapshots(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "snap-return-null", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "snap-return-null", &password).await;
    let supplier = seed_supplier_with_tax_id(&pool, "Molino Norte", None).await;
    let product = seed_product_with_sku(&pool, "Flour", None).await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    let purchase = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(2), dec!(50.00))],
        &[(method, dec!(100.00))],
        dec!(0.00),
    )
    .await;

    set_supplier_tax_id(&pool, supplier, "TAX-LATE").await;
    update_product_identity(&pool, product, None, Some("SKU-LATE")).await;

    let (status, summary) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{purchase}/returns"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["supplier_tax_id"], Value::Null);
    assert_eq!(summary["items"][0]["product_name"], "Flour");
    assert_eq!(summary["items"][0]["product_sku"], Value::Null);
    assert_eq!(summary["items"][0]["unit_code"], "unit");

    let (status, created) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(json!({
            "reason": "Damaged goods",
            "items": [{ "product_id": product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create: {created}");
    assert_eq!(created["items"][0]["product_name"], "Flour");
    assert_eq!(created["items"][0]["product_sku"], Value::Null);
    assert_eq!(created["items"][0]["unit_code"], "unit");
}

/// Purchase returns receive sequential document numbers (`1`, `2`, ...) on
/// create, idempotent replays return the original `doc_number` without burning
/// the sequence, and the summary exposes `purchase_doc_number` (`null` on
/// draft, positive integer once completed).
#[sqlx::test]
async fn purchase_returns_assign_sequential_doc_numbers_and_preserve_on_replay(pool: PgPool) {
    let (actor, password) = seed_user(&pool, "doc-num-returns", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "doc-num-returns", &password).await;
    let supplier = seed_supplier_with_tax_id(&pool, "Molino Sur", None).await;
    let product = seed_product_with_sku(&pool, "Flour", None).await;
    let (_wallet, method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    // A draft purchase has `purchase_doc_number: null` on its returns summary.
    let (status, draft) =
        call_json(&app, Some(&cookie), "POST", "/api/v1/purchases/draft", None).await;
    assert_eq!(status, StatusCode::CREATED, "draft: {draft}");
    let draft_id = draft["id"].as_str().expect("draft id");
    let (status, draft_summary) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{draft_id}/returns"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "draft summary: {draft_summary}");
    assert_eq!(draft_summary["purchase_doc_number"], Value::Null);

    // A completed purchase exposes its positive `purchase_doc_number`.
    let purchase = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(3), dec!(50.00))],
        &[(method, dec!(150.00))],
        dec!(0.00),
    )
    .await;
    let (status, summary) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{purchase}/returns"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["purchase_doc_number"], 1);

    // First return receives doc_number = 1.
    let payload = json!({
        "reason": "Damaged unit",
        "idempotency_key": "pr-doc-1",
        "items": [{ "product_id": product, "quantity": "1" }]
    });
    let (status, first) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "first: {first}");
    assert_eq!(first["doc_number"], 1);

    // Idempotent replay returns 200 with the same doc_number and does not burn the sequence.
    let (status, replay) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(payload),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["id"], first["id"]);
    assert_eq!(replay["doc_number"], 1);

    // Second distinct return receives doc_number = 2 (no gap from the replay).
    let (status, second) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(json!({
            "reason": "Second return",
            "idempotency_key": "pr-doc-2",
            "items": [{ "product_id": product, "quantity": "1" }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "second: {second}");
    assert_eq!(second["doc_number"], 2);

    // Summary lists both returns with their sequential doc_numbers.
    let (status, after) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{purchase}/returns"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "after: {after}");
    assert_eq!(after["purchase_doc_number"], 1);
    let returns = after["returns"].as_array().expect("returns");
    assert_eq!(returns.len(), 2);
    assert_eq!(returns[0]["doc_number"], 1);
    assert_eq!(returns[1]["doc_number"], 2);
}

/// Multi-tender wallet-refund purchase returns record one `payments` header
/// (`purchase_return_refund`/`inflow`) and `payment_tenders` 1:1 with each
/// `cash_leg` journal line, exposing `payment_id` and `payment_doc_number` on
/// create, GET summary, and idempotent replay without advancing the sequence.
#[sqlx::test]
async fn purchase_return_wallet_refund_records_operational_payment_and_preserves_on_replay(
    pool: PgPool,
) {
    let (actor, pw) = seed_user(&pool, "pr-op-pay", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "pr-op-pay", &pw).await;

    let supplier = seed_supplier(&pool, "Molino Sur").await;
    let product = seed_product(&pool, "Flour").await;
    let (cash_wallet, cash_method) = seed_wallet_and_method(&pool, "Cash Box", "Cash").await;
    let (bank_wallet, bank_method) = seed_wallet_and_method(&pool, "Bank Account", "Wire").await;

    // Completed purchase paid 40% cash + 60% wire (payment doc #1).
    let purchase = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(4), dec!(25.00))],
        &[(cash_method, dec!(40.00)), (bank_method, dec!(60.00))],
        dec!(0.00),
    )
    .await;

    let payload = json!({
        "reason": "Damaged sacks",
        "idempotency_key": "pr-op-1",
        "items": [{ "product_id": product, "quantity": "2" }],
    });
    let (status, first) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "first: {first}");

    let return_id: Uuid = first["id"].as_str().unwrap().parse().unwrap();
    let payment_id: Uuid = first["payment_id"]
        .as_str()
        .expect("payment_id")
        .parse()
        .unwrap();
    assert_eq!(first["payment_doc_number"], 2);

    // Verify payments header and 1:1 payment_tenders against cash_leg journal_lines.
    type PaymentRow = (
        i64,
        String,
        String,
        Decimal,
        Uuid,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
    );
    type TenderRow = (
        i16,
        Uuid,
        Uuid,
        Decimal,
        Uuid,
        Option<String>,
        Option<String>,
    );
    let payment_row: PaymentRow = sqlx::query_as(
        "SELECT doc_number, kind, direction, total, journal_entry_id,
                customer_id, supplier_id, sale_id, purchase_id, credit_note_id, purchase_return_id, note
         FROM payments WHERE id = $1",
    )
    .bind(payment_id)
    .fetch_one(&pool)
    .await
    .expect("payment row");
    let expected_entry_id: Uuid =
        sqlx::query_scalar("SELECT id FROM journal_entries WHERE purchase_return_id = $1")
            .bind(return_id)
            .fetch_one(&pool)
            .await
            .expect("journal entry");
    assert_eq!(payment_row.0, 2);
    assert_eq!(payment_row.1, "purchase_return_refund");
    assert_eq!(payment_row.2, "inflow");
    assert_eq!(payment_row.3, dec!(50.00));
    assert_eq!(payment_row.4, expected_entry_id);
    assert_eq!(payment_row.5, None);
    assert_eq!(payment_row.6, Some(supplier));
    assert_eq!(payment_row.7, None);
    assert_eq!(payment_row.8, None);
    assert_eq!(payment_row.9, None);
    assert_eq!(payment_row.10, Some(return_id));
    assert_eq!(payment_row.11, None);

    let tenders: Vec<TenderRow> = sqlx::query_as(
        "SELECT line_no, payment_method_id, wallet_id, amount, journal_line_id, reference_number, note
         FROM payment_tenders
         WHERE payment_id = $1
         ORDER BY line_no ASC",
    )
    .bind(payment_id)
    .fetch_all(&pool)
    .await
    .expect("tenders");
    let cash_legs: Vec<(Uuid, Uuid, Uuid, Decimal)> = sqlx::query_as(
        "SELECT jl.id, jl.payment_method_id, w.id, jl.debit
         FROM journal_lines jl
         JOIN wallets w ON w.ledger_account_id = jl.account_id
         WHERE jl.entry_id = $1 AND jl.line_kind = 'cash_leg'
         ORDER BY jl.line_no ASC",
    )
    .bind(expected_entry_id)
    .fetch_all(&pool)
    .await
    .expect("cash_legs");
    assert_eq!(tenders.len(), 2);
    assert_eq!(cash_legs.len(), 2);
    for (idx, (t, leg)) in tenders.iter().zip(cash_legs.iter()).enumerate() {
        assert_eq!(t.0, (idx + 1) as i16);
        assert_eq!(t.1, leg.1);
        assert_eq!(t.2, leg.2);
        assert_eq!(t.3, leg.3);
        assert_eq!(t.4, leg.0);
        assert_eq!(t.5, None);
        assert_eq!(t.6, None);
    }
    assert!(
        tenders
            .iter()
            .any(|t| t.2 == cash_wallet && t.3 == dec!(20.00))
    );
    assert!(
        tenders
            .iter()
            .any(|t| t.2 == bank_wallet && t.3 == dec!(30.00))
    );

    // Replay returns 200 with the same payment_id/doc_number and burns no sequence value.
    let (status, replay) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(payload),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["payment_id"], first["payment_id"]);
    assert_eq!(replay["payment_doc_number"], 2);

    // GET summary exposes the same payment_id and payment_doc_number.
    let (status, summary) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{purchase}/returns"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    assert_eq!(summary["returns"][0]["payment_id"], first["payment_id"]);
    assert_eq!(summary["returns"][0]["payment_doc_number"], 2);

    // Supplier account statement exposes operational_payment_id on return_refund lines
    // while keeping doc_number as the purchase return's doc_number.
    let (status, account) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/suppliers/{supplier}/account"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "supplier account status");
    let refund_entries: Vec<&Value> = account["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "return_refund")
        .collect();
    assert_eq!(refund_entries.len(), 2);
    for entry in refund_entries {
        assert_eq!(entry["doc_number"], first["doc_number"]);
        assert_eq!(entry["operational_payment_id"], first["payment_id"]);
    }

    // Second distinct wallet-refund return gets payment_doc_number = 3 (no replay gap).
    let (status, second) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(json!({
            "reason": "Second return",
            "idempotency_key": "pr-op-2",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "second: {second}");
    assert_eq!(second["payment_doc_number"], 3);
}

/// Debt-only and `supplier_credit` purchase returns create no `payments` row
/// and do not advance `payments_doc_number_seq`.
#[sqlx::test]
async fn purchase_return_without_wallet_refund_skips_operational_payment_and_preserves_sequence(
    pool: PgPool,
) {
    let (actor, pw) = seed_user(&pool, "pr-op-skip", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "pr-op-skip", &pw).await;

    let supplier = seed_supplier(&pool, "Distribuidora Norte").await;
    let product = seed_product(&pool, "Rice").await;
    let (_, cash_method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;

    // Mixed purchase: 4 x 25 = 100 (50 cash -> payment doc #1, 50 on_account).
    let purchase = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(4), dec!(25.00))],
        &[(cash_method, dec!(50.00))],
        dec!(50.00),
    )
    .await;

    // 1. Debt-only return (2 x 25 = 50 cancels all payable debt, 0 cash refunded).
    let (status, debt_ret) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(json!({
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "2" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "debt: {debt_ret}");
    assert_eq!(debt_ret["debt_cancelled"], "50.00");
    assert_eq!(debt_ret["refunds"].as_array().unwrap().len(), 0);
    assert_eq!(debt_ret["payment_id"], Value::Null);
    assert_eq!(debt_ret["payment_doc_number"], Value::Null);

    // 2. Supplier-credit return (1 x 25 = 25 granted as credit, 0 cash refunded).
    let (status, credit_ret) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(json!({
            "surplus_mode": "supplier_credit",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "credit: {credit_ret}");
    assert_eq!(credit_ret["credit_granted"], "25.00");
    assert_eq!(credit_ret["refunds"].as_array().unwrap().len(), 0);
    assert_eq!(credit_ret["payment_id"], Value::Null);
    assert_eq!(credit_ret["payment_doc_number"], Value::Null);

    let payments_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM payments")
        .fetch_one(&pool)
        .await
        .expect("payments count");
    assert_eq!(payments_count, 1);

    // 3. Final wallet_refund return (1 x 25 = 25) gets payment_doc_number = 2 (no seq gap).
    let (status, cash_ret) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(json!({
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "cash: {cash_ret}");
    assert!(cash_ret["payment_id"].as_str().is_some());
    assert_eq!(cash_ret["payment_doc_number"], 2);
}

/// Baseline regression: a legacy wallet-refund purchase return without a
/// `payments` row still reads on `GET` and replays on `POST` cleanly with
/// `payment_id: null` and `payment_doc_number: null`.
#[sqlx::test]
async fn purchase_return_reads_and_replay_preserve_legacy_wallet_refund_without_payment_row(
    pool: PgPool,
) {
    use organox::ledger::{
        self as app_ledger, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation,
        NewJournalEntry, NewJournalLine, PURCHASES_COST_ACCOUNT_ID,
    };

    let (actor, pw) = seed_user(&pool, "pr-legacy", Role::Owner).await;
    let app = app(pool.clone());
    let cookie = login_cookie(&app, "pr-legacy", &pw).await;

    let supplier = seed_supplier(&pool, "Legacy Supplier").await;
    let product = seed_product(&pool, "Oats").await;
    let (_, cash_method) = seed_wallet_and_method(&pool, "Cash", "Cash").await;
    let purchase = complete_purchase(
        &pool,
        actor,
        supplier,
        &[(product, dec!(2), dec!(40.00))],
        &[(cash_method, dec!(80.00))],
        dec!(0.00),
    )
    .await;

    let purchase_item_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM purchase_items WHERE purchase_id = $1 AND product_id = $2",
    )
    .bind(purchase)
    .bind(product)
    .fetch_one(&pool)
    .await
    .expect("purchase_item");
    let supplier_account: Uuid =
        sqlx::query_scalar("SELECT ledger_account_id FROM suppliers WHERE id = $1")
            .bind(supplier)
            .fetch_one(&pool)
            .await
            .expect("supplier account");
    let wallet_account: Uuid = sqlx::query_scalar(
        "SELECT w.ledger_account_id
         FROM payment_methods pm
         JOIN wallets w ON w.id = pm.wallet_id
         WHERE pm.id = $1",
    )
    .bind(cash_method)
    .fetch_one(&pool)
    .await
    .expect("wallet account");

    // Seed a legacy wallet_refund purchase return directly without a `payments` header.
    let legacy_ret_id = Uuid::now_v7();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO purchase_returns
             (id, purchase_id, total, surplus_mode, reason, idempotency_key, created_by)
         VALUES ($1, $2, 40.00, 'wallet_refund', 'Legacy return', 'legacy-pr-key', $3)",
    )
    .bind(legacy_ret_id)
    .bind(purchase)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO purchase_return_items
             (id, purchase_return_id, purchase_id, purchase_item_id, product_id,
              product_name, sku, unit_code, quantity, unit_cost)
         VALUES ($1, $2, $3, $4, $5, 'Oats', NULL, 'unit', 1, 40.00)",
    )
    .bind(Uuid::now_v7())
    .bind(legacy_ret_id)
    .bind(purchase)
    .bind(purchase_item_id)
    .bind(product)
    .execute(&mut *tx)
    .await
    .unwrap();

    let return_credit_line =
        NewJournalLine::debit(supplier_account, JournalLineKind::ReturnCredit, dec!(40.00));
    let return_credit_id = return_credit_line.id;
    let cash_line = NewJournalLine::debit(wallet_account, JournalLineKind::CashLeg, dec!(40.00))
        .with_payment_method(Some(cash_method));
    let refund_line =
        NewJournalLine::credit(supplier_account, JournalLineKind::ReturnRefund, dec!(40.00))
            .with_counterpart(cash_line.id);
    let refund_line_id = refund_line.id;

    app_ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: Uuid::now_v7(),
            entry_type: JournalEntryType::PurchaseReturn,
            source: JournalEntrySource::PurchaseReturn(legacy_ret_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("legacy purchase return"),
            created_by: actor,
            lines: vec![
                NewJournalLine::credit(
                    PURCHASES_COST_ACCOUNT_ID,
                    JournalLineKind::PurchasesLeg,
                    dec!(40.00),
                ),
                return_credit_line,
                cash_line,
                refund_line,
            ],
        },
    )
    .await
    .unwrap();
    app_ledger::insert_allocations(
        &mut tx,
        &[NewAllocation {
            source_line_id: return_credit_id,
            target_line_id: refund_line_id,
            amount: dec!(40.00),
        }],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // GET returns the legacy return cleanly with null payment fields and intact refund.
    let (status, summary) = call_json(
        &app,
        Some(&cookie),
        "GET",
        &format!("/api/v1/purchases/{purchase}/returns"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "summary: {summary}");
    let returns = summary["returns"].as_array().unwrap();
    assert_eq!(returns.len(), 1);
    assert_eq!(returns[0]["id"], legacy_ret_id.to_string());
    assert_eq!(returns[0]["payment_id"], Value::Null);
    assert_eq!(returns[0]["payment_doc_number"], Value::Null);
    assert_eq!(returns[0]["refunds"].as_array().unwrap().len(), 1);
    assert_eq!(returns[0]["refunds"][0]["amount"], "40.00");

    // Idempotent replay also returns 200 with null payment fields and intact refund.
    let (status, replay) = call_json(
        &app,
        Some(&cookie),
        "POST",
        &format!("/api/v1/purchases/{purchase}/returns"),
        Some(json!({
            "reason": "Legacy return",
            "idempotency_key": "legacy-pr-key",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replay: {replay}");
    assert_eq!(replay["id"], legacy_ret_id.to_string());
    assert_eq!(replay["payment_id"], Value::Null);
    assert_eq!(replay["payment_doc_number"], Value::Null);
    assert_eq!(replay["refunds"][0]["amount"], "40.00");
}
