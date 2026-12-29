//! Integration tests for the live proportional price-update preview engine and
//! ledger debit-note support.

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::NaiveDate;
use common::{app, test_password};
use organox::auth::model::Role;
use organox::auth::password;
use organox::auth::repository::{self as auth_repo, NewUser};
use organox::auth::validation;
use organox::catalog::model::{MovementReason, ProductKind};
use organox::catalog::service::{self as catalog, CreateProductInput, RecordMovementInput};
use organox::debit_notes::pricing::{
    PriceUpdateSettings, preview_all_customers_price_updates, preview_customer_price_updates,
};
use organox::ledger::{
    self, JournalEntrySource, JournalEntryType, JournalLineKind, NewAllocation, NewJournalEntry,
    NewJournalLine, NewReversal, SALES_REVENUE_ACCOUNT_ID,
};
use organox::payments::service::{self as payments, CreateMethodInput, CreateWalletInput};
use organox::settings::model::{UnpaidSalePriceUpdateDirection, UnpaidSalePriceUpdateTiming};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

fn up_only() -> PriceUpdateSettings {
    PriceUpdateSettings {
        enabled: true,
        timing: UnpaidSalePriceUpdateTiming::Immediately,
        direction: UnpaidSalePriceUpdateDirection::UpOnly,
    }
}

fn both() -> PriceUpdateSettings {
    PriceUpdateSettings {
        enabled: true,
        timing: UnpaidSalePriceUpdateTiming::Immediately,
        direction: UnpaidSalePriceUpdateDirection::Both,
    }
}

fn business_today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 28).unwrap()
}

async fn seed_owner(pool: &PgPool) -> (Uuid, String) {
    let raw = test_password();
    let username = validation::ValidatedUsername::parse("owner").expect("username");
    let display_name = validation::ValidatedDisplayName::parse("owner").expect("display_name");
    let hash = password::hash(&raw).expect("hash");
    let id = auth_repo::create_user(
        pool,
        NewUser {
            username: &username,
            display_name: &display_name,
            email: None,
            password_hash: &hash,
            role: Role::Owner,
        },
    )
    .await
    .expect("owner");
    (id, raw)
}

async fn login(router: &axum::Router, username: &str, pw: &str) -> String {
    let res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "username": username, "password": pw }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    res.headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn send(
    router: &axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        req = req.header("cookie", c);
    }
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = router
        .clone()
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

async fn seed_method(pool: &PgPool) -> Uuid {
    let wallet_id = payments::create_wallet(
        pool,
        CreateWalletInput {
            name: "Cash".to_string(),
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

async fn seed_product(pool: &PgPool, actor: Uuid, name: &str, price: Decimal) -> Uuid {
    let id = catalog::create_product(
        pool,
        CreateProductInput {
            kind: ProductKind::Product,
            sku: None,
            barcode: None,
            name: name.to_string(),
            description: None,
            cost: Some(dec!(50.00)),
            price: Some(price),
            markup_percent: None,
            min_stock: None,
            max_stock: None,
        },
    )
    .await
    .expect("product");
    catalog::record_movement(
        pool,
        RecordMovementInput {
            product_id: id,
            reason: MovementReason::Purchase,
            quantity: dec!(100),
            unit_cost: None,
            note: None,
            actor_id: actor,
        },
    )
    .await
    .expect("stock");
    id
}

async fn set_price(pool: &PgPool, product_id: Uuid, price: Decimal) {
    sqlx::query("UPDATE products SET price = $2 WHERE id = $1")
        .bind(product_id)
        .bind(price)
        .execute(pool)
        .await
        .expect("update product price");
}

async fn create_customer(router: &axum::Router, cookie: &str, name: &str) -> Uuid {
    let (st, body) = send(
        router,
        "POST",
        "/api/v1/customers",
        Some(cookie),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create customer: {body}");
    body["id"].as_str().unwrap().parse().unwrap()
}

async fn complete_sale(
    router: &axum::Router,
    cookie: &str,
    customer: Uuid,
    product: Uuid,
    qty: &str,
    payments_json: Value,
    on_account: &str,
) -> Uuid {
    let (st, draft) = send(router, "POST", "/api/v1/sales/draft", Some(cookie), None).await;
    assert!(
        st == StatusCode::CREATED || st == StatusCode::OK,
        "open sale draft: {st} {draft}"
    );
    let sale_id: Uuid = draft["id"].as_str().unwrap().parse().unwrap();

    let (st, body) = send(
        router,
        "PUT",
        &format!("/api/v1/sales/{sale_id}/customer"),
        Some(cookie),
        Some(json!({ "customer_id": customer })),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "set sale customer: {body}");

    let (st, body) = send(
        router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/items"),
        Some(cookie),
        Some(json!({ "product_id": product, "quantity": qty })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "add sale item: {body}");

    let (st, body) = send(
        router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/complete"),
        Some(cookie),
        Some(json!({ "payments": payments_json, "on_account": on_account })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "complete sale: {body}");
    sale_id
}

async fn collect_receipt(
    router: &axum::Router,
    cookie: &str,
    customer: Uuid,
    method_id: Uuid,
    amount: &str,
) -> Value {
    let (st, body) = send(
        router,
        "POST",
        &format!("/api/v1/customers/{customer}/receipts"),
        Some(cookie),
        Some(json!({
            "payment_method_id": method_id,
            "amount": amount,
            "allocations": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "collect receipt: {body}");
    body
}

struct SaleItemInfo {
    id: Uuid,
    product_id: Uuid,
    product_name: String,
    sku: Option<String>,
    unit_code: String,
}

async fn sale_item_info(pool: &PgPool, sale_id: Uuid) -> SaleItemInfo {
    let row: (Uuid, Uuid, String, Option<String>, String) = sqlx::query_as(
        "SELECT id, product_id, product_name, sku, unit_code
         FROM sale_items
         WHERE sale_id = $1
         ORDER BY created_at ASC, id ASC
         LIMIT 1",
    )
    .bind(sale_id)
    .fetch_one(pool)
    .await
    .expect("sale item");
    SaleItemInfo {
        id: row.0,
        product_id: row.1,
        product_name: row.2,
        sku: row.3,
        unit_code: row.4,
    }
}

async fn customer_account_id(pool: &PgPool, customer_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT ledger_account_id FROM customers WHERE id = $1")
        .bind(customer_id)
        .fetch_one(pool)
        .await
        .expect("customer account")
}

async fn outstanding_for_sale(pool: &PgPool, sale_id: Uuid) -> Decimal {
    ledger::repository::open_charge_lines_for_sale(pool, sale_id)
        .await
        .expect("open charge lines")
        .into_iter()
        .map(|line| line.outstanding)
        .sum()
}

struct DebitNoteLine<'a> {
    sale_id: Uuid,
    sale_item_id: Uuid,
    product_id: Uuid,
    product_name: &'a str,
    sku: Option<&'a str>,
    unit_code: &'a str,
    net_quantity: Decimal,
    previous_unit_price: Decimal,
    new_unit_price: Decimal,
    delta_amount: Decimal,
}

async fn emit_debit_note(
    pool: &PgPool,
    actor: Uuid,
    customer_id: Uuid,
    unpaid_ratio: Decimal,
    baseline_total: Decimal,
    new_total: Decimal,
    line: DebitNoteLine<'_>,
) -> (Uuid, Uuid) {
    let mut tx = pool.begin().await.expect("begin debit note tx");
    let account_id = customer_account_id(pool, customer_id).await;
    let (customer_name, customer_tax_id): (String, Option<String>) =
        sqlx::query_as("SELECT name, tax_id FROM customers WHERE id = $1")
            .bind(customer_id)
            .fetch_one(&mut *tx)
            .await
            .expect("customer header");
    let debit_note_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO debit_notes
            (id, sale_id, customer_id, customer_name, customer_tax_id, total, unpaid_ratio,
             baseline_basket_total, new_basket_total, trigger_source, note, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'manual_customer', 'Price update', $10)",
    )
    .bind(debit_note_id)
    .bind(line.sale_id)
    .bind(customer_id)
    .bind(customer_name)
    .bind(customer_tax_id)
    .bind(line.delta_amount)
    .bind(unpaid_ratio)
    .bind(baseline_total)
    .bind(new_total)
    .bind(actor)
    .execute(&mut *tx)
    .await
    .expect("insert debit note header");

    sqlx::query(
        "INSERT INTO debit_note_items
            (id, debit_note_id, sale_id, sale_item_id, product_id, product_name, sku,
             unit_code, net_quantity, previous_unit_price, new_unit_price, delta_amount)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(Uuid::now_v7())
    .bind(debit_note_id)
    .bind(line.sale_id)
    .bind(line.sale_item_id)
    .bind(line.product_id)
    .bind(line.product_name)
    .bind(line.sku)
    .bind(line.unit_code)
    .bind(line.net_quantity)
    .bind(line.previous_unit_price)
    .bind(line.new_unit_price)
    .bind(line.delta_amount)
    .execute(&mut *tx)
    .await
    .expect("insert debit note item");

    let entry_id = Uuid::now_v7();
    let amount = line.delta_amount.abs();
    let (price_credit_line_id, lines) = if line.delta_amount > Decimal::ZERO {
        (
            None,
            vec![
                NewJournalLine::debit(account_id, JournalLineKind::Charge, amount),
                NewJournalLine::credit(
                    SALES_REVENUE_ACCOUNT_ID,
                    JournalLineKind::RevenueLeg,
                    amount,
                ),
            ],
        )
    } else {
        let price_credit = NewJournalLine::credit(account_id, JournalLineKind::PriceCredit, amount);
        let source_id = price_credit.id;
        (
            Some(source_id),
            vec![
                NewJournalLine::debit(
                    SALES_REVENUE_ACCOUNT_ID,
                    JournalLineKind::RevenueLeg,
                    amount,
                ),
                price_credit,
            ],
        )
    };

    ledger::post_entry(
        &mut tx,
        NewJournalEntry {
            id: entry_id,
            entry_type: JournalEntryType::DebitNote,
            source: JournalEntrySource::DebitNote(debit_note_id),
            reverses_entry_id: None,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Price update"),
            created_by: actor,
            lines,
        },
    )
    .await
    .expect("post debit note entry");

    if let Some(source_line_id) = price_credit_line_id {
        let open_lines = ledger::repository::open_charge_lines_for_sale(&mut *tx, line.sale_id)
            .await
            .expect("open charge lines in tx");
        let mut remaining = amount;
        let mut allocations = Vec::new();
        for open in open_lines {
            if remaining.is_zero() {
                break;
            }
            let take = remaining.min(open.outstanding);
            if take > Decimal::ZERO {
                allocations.push(NewAllocation {
                    source_line_id,
                    target_line_id: open.line_id,
                    amount: take,
                });
                remaining -= take;
            }
        }
        assert!(remaining.is_zero(), "price credit must fit open charges");
        ledger::insert_allocations(&mut tx, &allocations)
            .await
            .expect("insert price credit allocations");
    }

    tx.commit().await.expect("commit debit note tx");
    (debit_note_id, entry_id)
}

async fn emit_preview_debit_note(
    pool: &PgPool,
    actor: Uuid,
    customer_id: Uuid,
    sale_id: Uuid,
    preview: &organox::debit_notes::pricing::SalePriceUpdatePreview,
) -> (Uuid, Uuid) {
    assert_eq!(preview.items.len(), 1, "fixture expects one changed line");
    let info = sale_item_info(pool, sale_id).await;
    let item = &preview.items[0];
    emit_debit_note(
        pool,
        actor,
        customer_id,
        preview.unpaid_ratio,
        preview.baseline_basket_total,
        preview.new_basket_total,
        DebitNoteLine {
            sale_id,
            sale_item_id: info.id,
            product_id: info.product_id,
            product_name: &info.product_name,
            sku: info.sku.as_deref(),
            unit_code: &info.unit_code,
            net_quantity: item.net_quantity,
            previous_unit_price: item.previous_unit_price,
            new_unit_price: item.new_unit_price,
            delta_amount: item.delta_amount,
        },
    )
    .await
}

async fn reverse_ledger_entry(pool: &PgPool, actor: Uuid, entry_id: Uuid) {
    let mut tx = pool.begin().await.expect("begin reversal tx");
    ledger::post_reversal(
        &mut tx,
        NewReversal {
            reverses_entry_id: entry_id,
            idempotency_scope: None,
            idempotency_key: None,
            idempotency_hash: None,
            note: Some("Reverse price update"),
            created_by: actor,
        },
    )
    .await
    .expect("reverse debit note entry");
    tx.commit().await.expect("commit reversal tx");
}

#[sqlx::test]
async fn live_preview_full_unpaid_sale_revalues_whole_basket(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let product = seed_product(&pool, actor, "Bags", dec!(10000.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Full Unpaid").await;
    let sale_id = complete_sale(
        &router,
        &cookie,
        customer,
        product,
        "2",
        json!([]),
        "20000.00",
    )
    .await;
    set_price(&pool, product, dec!(12000.00)).await;

    let preview = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("preview");
    assert_eq!(preview.sales.len(), 1);
    let sale = &preview.sales[0];
    assert_eq!(sale.sale_id, sale_id);
    assert_eq!(sale.open_outstanding, dec!(20000.00));
    assert_eq!(sale.baseline_basket_total, dec!(20000.00));
    assert_eq!(sale.new_basket_total, dec!(24000.00));
    assert_eq!(sale.unpaid_ratio, dec!(1.000000));
    assert_eq!(sale.total_delta, dec!(4000.00));
    assert_eq!(sale.items.len(), 1);
    assert_eq!(sale.items[0].net_quantity, dec!(2));
    assert_eq!(sale.items[0].previous_unit_price, dec!(10000.00));
    assert_eq!(sale.items[0].new_unit_price, dec!(12000.00));
    assert_eq!(sale.items[0].delta_amount, dec!(4000.00));
    assert_eq!(preview.total_delta, dec!(4000.00));
}

#[sqlx::test]
async fn live_preview_combines_upfront_and_on_account_partial_payments(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let method_id = seed_method(&pool).await;
    let product = seed_product(&pool, actor, "Bags", dec!(10000.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Partially Paid").await;
    let _sale_id = complete_sale(
        &router,
        &cookie,
        customer,
        product,
        "2",
        json!([{ "payment_method_id": method_id, "amount": "5000.00" }]),
        "15000.00",
    )
    .await;
    let _receipt = collect_receipt(&router, &cookie, customer, method_id, "5000.00").await;
    set_price(&pool, product, dec!(12000.00)).await;

    let preview = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("preview");
    assert_eq!(preview.sales.len(), 1);
    let sale = &preview.sales[0];
    assert_eq!(sale.open_outstanding, dec!(10000.00));
    assert_eq!(sale.unpaid_ratio, dec!(0.500000));
    assert_eq!(sale.total_delta, dec!(2000.00));
    assert_eq!(sale.items[0].delta_amount, dec!(2000.00));
}

#[sqlx::test]
async fn live_preview_rebases_across_consecutive_payments_and_price_increases(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let method_id = seed_method(&pool).await;
    let product = seed_product(&pool, actor, "Bags", dec!(10000.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Consecutive").await;
    let sale_id = complete_sale(
        &router,
        &cookie,
        customer,
        product,
        "2",
        json!([]),
        "20000.00",
    )
    .await;

    // First increase: 2 @ $10,000 -> $12,000; full debt is unpaid, delta = $4,000.
    set_price(&pool, product, dec!(12000.00)).await;
    let first = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("first preview");
    let first_sale = first.sales.first().expect("first sale preview");
    assert_eq!(first_sale.total_delta, dec!(4000.00));
    assert_eq!(first_sale.items[0].previous_unit_price, dec!(10000.00));
    assert_eq!(first_sale.items[0].new_unit_price, dec!(12000.00));
    let (_dn1, _entry1) =
        emit_preview_debit_note(&pool, actor, customer, sale_id, first_sale).await;
    assert_eq!(outstanding_for_sale(&pool, sale_id).await, dec!(24000.00));

    // Pay $12,000 -> half remains, then increase to $15,000: 50% of $6,000 = $3,000.
    let _receipt = collect_receipt(&router, &cookie, customer, method_id, "12000.00").await;
    assert_eq!(outstanding_for_sale(&pool, sale_id).await, dec!(12000.00));
    set_price(&pool, product, dec!(15000.00)).await;
    let second = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("second preview");
    let second_sale = second.sales.first().expect("second sale preview");
    assert_eq!(second_sale.open_outstanding, dec!(12000.00));
    assert_eq!(second_sale.baseline_basket_total, dec!(24000.00));
    assert_eq!(second_sale.new_basket_total, dec!(30000.00));
    assert_eq!(second_sale.unpaid_ratio, dec!(0.500000));
    assert_eq!(second_sale.total_delta, dec!(3000.00));
    assert_eq!(second_sale.items[0].previous_unit_price, dec!(12000.00));
    assert_eq!(second_sale.items[0].new_unit_price, dec!(15000.00));
    assert_eq!(second_sale.items[0].delta_amount, dec!(3000.00));
    let (_dn2, _entry2) =
        emit_preview_debit_note(&pool, actor, customer, sale_id, second_sale).await;
    assert_eq!(outstanding_for_sale(&pool, sale_id).await, dec!(15000.00));

    // Re-baselined at $15,000 with no catalog change: nothing left to emit.
    let settled = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("settled preview");
    assert!(settled.sales.is_empty());
}

#[sqlx::test]
async fn live_preview_revalues_only_unreturned_quantity_after_partial_credit_note(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let product = seed_product(&pool, actor, "Bags", dec!(100.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Partial Return").await;
    let sale_id = complete_sale(
        &router,
        &cookie,
        customer,
        product,
        "3",
        json!([]),
        "300.00",
    )
    .await;

    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/sales/{sale_id}/credit-notes"),
        Some(&cookie),
        Some(json!({
            "reason": "Return one bag before increase",
            "surplus_mode": "wallet_refund",
            "items": [{ "product_id": product, "quantity": "1" }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "credit note: {body}");
    set_price(&pool, product, dec!(150.00)).await;

    let preview = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("preview");
    let sale = preview.sales.first().expect("sale preview");
    assert_eq!(sale.open_outstanding, dec!(200.00));
    assert_eq!(sale.baseline_basket_total, dec!(200.00));
    assert_eq!(sale.new_basket_total, dec!(300.00));
    assert_eq!(sale.unpaid_ratio, dec!(1.000000));
    assert_eq!(sale.total_delta, dec!(100.00));
    assert_eq!(sale.items[0].net_quantity, dec!(2));
    assert_eq!(sale.items[0].delta_amount, dec!(100.00));
}

#[sqlx::test]
async fn live_preview_restores_baseline_after_reversed_debit_note(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let product = seed_product(&pool, actor, "Bags", dec!(100.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Reversed DN").await;
    let sale_id = complete_sale(
        &router,
        &cookie,
        customer,
        product,
        "2",
        json!([]),
        "200.00",
    )
    .await;

    set_price(&pool, product, dec!(120.00)).await;
    let first = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("first preview");
    let first_sale = first.sales.first().expect("first sale preview");
    let (_dn, entry) = emit_preview_debit_note(&pool, actor, customer, sale_id, first_sale).await;
    assert_eq!(outstanding_for_sale(&pool, sale_id).await, dec!(240.00));

    reverse_ledger_entry(&pool, actor, entry).await;
    assert_eq!(outstanding_for_sale(&pool, sale_id).await, dec!(200.00));

    let restored = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("restored preview");
    let sale = restored.sales.first().expect("sale preview after reversal");
    assert_eq!(sale.open_outstanding, dec!(200.00));
    assert_eq!(sale.baseline_basket_total, dec!(200.00));
    assert_eq!(sale.total_delta, dec!(40.00));
    assert_eq!(sale.items[0].previous_unit_price, dec!(100.00));
    assert_eq!(sale.items[0].new_unit_price, dec!(120.00));
}

#[sqlx::test]
async fn live_preview_reopens_unpaid_share_after_reversed_payment(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let method_id = seed_method(&pool).await;
    let product = seed_product(&pool, actor, "Bags", dec!(100.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Reversed Payment").await;
    let sale_id = complete_sale(
        &router,
        &cookie,
        customer,
        product,
        "2",
        json!([]),
        "200.00",
    )
    .await;

    let receipt = collect_receipt(&router, &cookie, customer, method_id, "100.00").await;
    let payment_id = receipt["operational_payment_id"]
        .as_str()
        .expect("operational payment id")
        .parse::<Uuid>()
        .expect("uuid");
    set_price(&pool, product, dec!(120.00)).await;

    let paid_preview =
        preview_customer_price_updates(&pool, customer, &up_only(), business_today())
            .await
            .expect("paid preview");
    let paid_sale = paid_preview.sales.first().expect("paid sale");
    assert_eq!(paid_sale.unpaid_ratio, dec!(0.500000));
    assert_eq!(paid_sale.total_delta, dec!(20.00));

    let (st, body) = send(
        &router,
        "POST",
        &format!("/api/v1/payments/{payment_id}/reverse"),
        Some(&cookie),
        Some(json!({ "reason": "Bounced transfer" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "reverse payment: {body}");

    let reopened = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("reopened preview");
    let sale = reopened.sales.first().expect("reopened sale");
    assert_eq!(outstanding_for_sale(&pool, sale_id).await, dec!(200.00));
    assert_eq!(sale.open_outstanding, dec!(200.00));
    assert_eq!(sale.unpaid_ratio, dec!(1.000000));
    assert_eq!(sale.total_delta, dec!(40.00));
}

#[sqlx::test]
async fn live_batch_preview_lists_only_customers_with_eligible_open_sales(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let method_id = seed_method(&pool).await;
    let product = seed_product(&pool, actor, "Bags", dec!(100.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let alpha = create_customer(&router, &cookie, "Alpha").await;
    let beta = create_customer(&router, &cookie, "Beta").await;
    let paid = create_customer(&router, &cookie, "Paid").await;

    let _alpha_sale =
        complete_sale(&router, &cookie, alpha, product, "2", json!([]), "200.00").await;
    let _beta_sale = complete_sale(&router, &cookie, beta, product, "1", json!([]), "100.00").await;
    let _paid_sale = complete_sale(
        &router,
        &cookie,
        paid,
        product,
        "1",
        json!([{ "payment_method_id": method_id, "amount": "100.00" }]),
        "0.00",
    )
    .await;
    set_price(&pool, product, dec!(120.00)).await;

    let batch = preview_all_customers_price_updates(&pool, &up_only(), business_today())
        .await
        .expect("batch preview");
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[0].customer_id, alpha);
    assert_eq!(batch[0].customer_name, "Alpha");
    assert_eq!(batch[0].total_delta, dec!(40.00));
    assert_eq!(batch[0].baseline_basket_total, dec!(200.00));
    assert_eq!(batch[0].new_basket_total, dec!(240.00));
    assert_eq!(batch[1].customer_id, beta);
    assert_eq!(batch[1].customer_name, "Beta");
    assert_eq!(batch[1].total_delta, dec!(20.00));
    assert_eq!(batch[1].baseline_basket_total, dec!(100.00));
    assert_eq!(batch[1].new_basket_total, dec!(120.00));
}

#[sqlx::test]
async fn decrease_debit_note_allocates_price_credit_and_reversal_restores_open_charge(
    pool: PgPool,
) {
    let (actor, pw) = seed_owner(&pool).await;
    let product = seed_product(&pool, actor, "Bags", dec!(100.00)).await;
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Decrease").await;
    let sale_id = complete_sale(
        &router,
        &cookie,
        customer,
        product,
        "2",
        json!([]),
        "200.00",
    )
    .await;

    set_price(&pool, product, dec!(80.00)).await;
    let preview = preview_customer_price_updates(&pool, customer, &both(), business_today())
        .await
        .expect("downward preview");
    let sale = preview.sales.first().expect("sale preview");
    assert_eq!(sale.total_delta, dec!(-40.00));
    assert_eq!(sale.items[0].delta_amount, dec!(-40.00));
    let (_dn, entry) = emit_preview_debit_note(&pool, actor, customer, sale_id, sale).await;
    assert_eq!(outstanding_for_sale(&pool, sale_id).await, dec!(160.00));

    reverse_ledger_entry(&pool, actor, entry).await;
    assert_eq!(outstanding_for_sale(&pool, sale_id).await, dec!(200.00));

    let reopened = preview_customer_price_updates(&pool, customer, &both(), business_today())
        .await
        .expect("reopened preview");
    let sale = reopened.sales.first().expect("sale after reversal");
    assert_eq!(sale.total_delta, dec!(-40.00));
}

#[sqlx::test]
async fn fractional_quantity_rounds_line_subtotals_consistently_in_preview(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let product = seed_product(&pool, actor, "Bulk", dec!(33.33)).await;
    sqlx::query("UPDATE products SET unit_id = (SELECT id FROM product_units WHERE code = 'kg') WHERE id = $1")
        .bind(product)
        .execute(&pool)
        .await
        .expect("set product unit to kg");
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Fractional Quantity").await;
    complete_sale(
        &router,
        &cookie,
        customer,
        product,
        "1.5",
        json!([]),
        "50.00",
    )
    .await;
    set_price(&pool, product, dec!(33.34)).await;

    let (status, settings) = send(
        &router,
        "PATCH",
        "/api/v1/settings",
        Some(&cookie),
        Some(json!({
            "unpaid_sale_price_update_enabled": true,
            "unpaid_sale_price_update_timing": "immediately",
            "unpaid_sale_price_update_direction": "up_only",
            "unpaid_sale_price_update_allow_waive": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "enable price updates: {settings}");

    let (status, account) = send(
        &router,
        "GET",
        &format!("/api/v1/customers/{customer}/account"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "account preview: {account}");
    let pending = account["pending_price_updates"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "one eligible preview: {account}");
    let sale = &pending[0];
    assert_eq!(sale["open_outstanding"], "50.00");
    assert_eq!(sale["baseline_basket_total"], "50.00");
    assert_eq!(sale["new_basket_total"], "50.01");
    assert_eq!(sale["delta_total"], "0.01");
    assert_eq!(sale["updated_outstanding"], "50.01");
    assert_eq!(sale["items"][0]["delta_amount"], "0.01");
}

#[sqlx::test]
async fn fractional_quantity_unchanged_rounded_line_has_no_preview(pool: PgPool) {
    let (actor, pw) = seed_owner(&pool).await;
    let product = seed_product(&pool, actor, "Half Unit", dec!(33.33)).await;
    sqlx::query("UPDATE products SET unit_id = (SELECT id FROM product_units WHERE code = 'kg') WHERE id = $1")
        .bind(product)
        .execute(&pool)
        .await
        .expect("set product unit to kg");
    let router = app(pool.clone());
    let cookie = login(&router, "owner", &pw).await;
    let customer = create_customer(&router, &cookie, "Unchanged Rounded Line").await;
    complete_sale(
        &router,
        &cookie,
        customer,
        product,
        "0.5",
        json!([]),
        "16.67",
    )
    .await;
    set_price(&pool, product, dec!(33.34)).await;

    let preview = preview_customer_price_updates(&pool, customer, &up_only(), business_today())
        .await
        .expect("preview");
    assert!(
        preview.sales.is_empty(),
        "no phantom price update: {preview:?}"
    );
    assert_eq!(preview.total_delta, dec!(0.00));
}
